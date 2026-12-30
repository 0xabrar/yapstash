mod args;
mod collect;
mod cursor;
mod history;
mod mcp;
mod output;
mod parallel;
mod read;
mod search;
#[cfg(target_os = "linux")]
mod service;
mod words;

use anyhow::{ensure, Context, Result};
use args::{Action, Args, Read, Search};
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use clap::{CommandFactory, Parser};
use history::Chat;
use regex::{Regex, RegexBuilder};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    time::{SystemTime, UNIX_EPOCH},
};
use store::{ChatKind, Entry, EntryKind, Pattern, Who};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Messages,
    Titles,
}
impl Scope {
    fn count_key(self) -> &'static str {
        match self {
            Self::Messages => "message_count",
            Self::Titles => "title_count",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Messages => "messages",
            Self::Titles => "titles",
        }
    }
}
fn stamp(s: &str) -> Result<i64> {
    Ok(DateTime::parse_from_rfc3339(s)?.timestamp_millis())
}
fn bound(s: &str, end: bool) -> Result<i64> {
    if let Ok(day) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Ok(day
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis()
            + if end { 86399999 } else { 0 });
    }
    const MINUTE_LEN: usize = "YYYY-MM-DDTHH:MM".len();
    let mut timestamp = s.to_owned();
    if s.get(MINUTE_LEN..)
        .is_some_and(|zone| zone.is_empty() || zone.starts_with(['Z', 'z', '+', '-']))
    {
        timestamp.insert_str(MINUTE_LEN, ":00");
    }
    let time = stamp(&timestamp).or_else(|_| stamp(&format!("{timestamp}Z")));
    time.ok().with_context(|| {
        format!("{s:?} is not a date or time. Use 2026-12-17, 2026-12-17T14:00 or 2026-12-17T09:00-05:00")
    })
}
fn iso(t: i64) -> Result<String> {
    Ok(DateTime::<Utc>::from_timestamp_millis(t)
        .context("invalid time")?
        .to_rfc3339_opts(SecondsFormat::Millis, true))
}
struct Filter {
    scope: Scope,
    terms: Vec<String>,
    pattern: Option<Pattern>,
    matcher: Option<Regex>,
    lo: i64,
    hi: i64,
    who: Option<Who>,
    kinds: Vec<EntryKind>,
    replies: bool,
    chars: Option<u32>,
}
const SAID: [EntryKind; 5] = [
    EntryKind::Message,
    EntryKind::Question,
    EntryKind::Answer,
    EntryKind::Plan,
    EntryKind::Shown,
];
impl Filter {
    fn new(
        scope: Scope,
        who: &str,
        types: &[String],
        since: &Option<String>,
        until: &Option<String>,
        chars: Option<u32>,
    ) -> Result<Self> {
        ensure!(
            scope == Scope::Messages || who == "any",
            "title searches have no speaker. Omit --who"
        );
        let at = |option: &'static str, date: &Option<String>, end| {
            let date = date.as_deref().map(|s| bound(s, end));
            date.transpose().context(option)
        };
        let lo = at("--since", since, false)?.unwrap_or(i64::MIN);
        let hi = at("--until", until, true)?.unwrap_or(i64::MAX);
        ensure!(lo <= hi, "--since is later than --until");
        let kinds: Vec<EntryKind> = types.iter().map(|t| t.parse()).collect::<Result<_>>()?;
        Ok(Self {
            scope,
            terms: vec![],
            pattern: None,
            matcher: None,
            lo,
            hi,
            who: match who {
                "any" => None,
                who => Some(who.parse()?),
            },
            kinds: match kinds.is_empty() {
                true => SAID.to_vec(),
                false => kinds,
            },
            replies: false,
            chars,
        })
    }
    fn for_read(a: &Read) -> Result<Self> {
        let scope = Scope::Messages;
        Self::new(scope, &a.who, &a.types, &a.since, &a.until, a.chars)
    }
    fn for_search(a: &Search) -> Result<Self> {
        let scope = match a.titles {
            true => Scope::Titles,
            false => Scope::Messages,
        };
        ensure!(
            a.terms.iter().all(|t| !t.trim().is_empty()),
            "empty term. Omit terms to match every message"
        );
        ensure!(
            !a.regex || !a.terms.is_empty(),
            "--regex needs a search pattern"
        );
        let mut f = Self::new(scope, &a.who, &a.types, &a.since, &a.until, a.chars)?;
        f.pattern = match (a.terms.is_empty() || a.words, a.regex) {
            (true, _) => None,
            (_, true) => Some(Pattern::regex(&a.terms, !a.any)?),
            (_, false) => Some(Pattern::literal(&a.terms, !a.any)?),
        };
        if !(a.terms.is_empty() || a.words || a.count || a.by_chat || a.full) {
            let parts = a.terms.iter().map(|t| match a.regex {
                true => format!("(?:{t})"),
                false => regex::escape(t),
            });
            let any = parts.collect::<Vec<_>>().join("|");
            f.matcher = Some(RegexBuilder::new(&any).case_insensitive(true).build()?);
        }
        f.replies = a.by_chat && a.who == "human" && a.terms.is_empty();
        f.terms = a.terms.clone();
        Ok(f)
    }
    fn saved(&self) -> store::Filter {
        store::Filter {
            since: Some(self.lo),
            until: Some(self.hi),
            who: match self.who {
                None => vec![],
                Some(who) if self.replies => vec![who, Who::Agent],
                Some(who) => vec![who],
            },
            kinds: self.kinds.clone(),
            pattern: self.pattern.clone(),
        }
    }
    fn hears(&self, entry: &Entry) -> bool {
        match self.who {
            Some(who) => entry.who == who,
            None => entry.who != Who::Injected || entry.names_agent(),
        }
    }
    fn hits(&self, time: i64, text: &str) -> Option<Vec<usize>> {
        if !(self.lo..=self.hi).contains(&time) {
            return None;
        }
        match &self.pattern {
            Some(pattern) => pattern.hits(text),
            None => Some(vec![]),
        }
    }
    fn refuses(&self, a: &Search, chat: &Chat) -> Option<&'static str> {
        let kind = match a.titles || a.started_by.is_some() {
            true => a.kind.as_deref().unwrap_or("all"),
            false => a.kind.as_deref().unwrap_or("main"),
        };
        if a.branch
            .as_ref()
            .is_some_and(|branch| chat.about.git.branch.as_ref() != Some(branch))
        {
            Some("does not match --branch")
        } else if a
            .pr
            .as_ref()
            .is_some_and(|pr| !chat.about.git.pull_requests.contains(pr))
        {
            Some("does not match --pr")
        } else if kind != "all" && kind != chat.about.kind.as_str() {
            Some(match chat.about.kind {
                ChatKind::Main => "is a main chat. Use --kind main",
                ChatKind::Delegate => "is a delegate. Add --kind delegate",
                ChatKind::Subagent => "is a subagent. Add --kind subagent",
            })
        } else {
            None
        }
    }
}
fn digest(v: &str) -> String {
    format!("{:x}", Sha256::digest(v.as_bytes()))[..24].to_string()
}

struct Row {
    reference: String,
    time: i64,
    who: &'static str,
    kind: EntryKind,
    to: Option<String>,
    text: String,
    queued: bool,
    excerpt_around: usize,
}
impl Row {
    fn said(entry: Entry) -> Self {
        Self {
            reference: entry.reference,
            time: entry.time,
            who: entry.who.as_str(),
            kind: entry.kind,
            to: entry.to,
            text: entry.text,
            queued: entry.queued,
            excerpt_around: 0,
        }
    }
    fn title(chat: &Chat) -> Self {
        Self {
            reference: chat.key(),
            time: chat.last_at,
            who: "title",
            kind: EntryKind::Message,
            to: None,
            text: chat.about.title.clone().unwrap_or_default(),
            queued: false,
            excerpt_around: 0,
        }
    }
}
fn render(chat: &Chat, row: &Row, full: bool, f: &Filter) -> Result<Value> {
    let mut body = row.text.as_str();
    let mut clipped = false;
    let mut left = false;
    if !full && body.len() > f.chars.unwrap_or(520) as usize {
        let width = f.chars.unwrap_or(520) as usize;
        let at = f
            .matcher
            .as_ref()
            .and_then(|r| r.find(body))
            .map_or(row.excerpt_around, |m| m.start());
        let start = if body.is_ascii() {
            at.saturating_sub(width / 4).min(body.len() - width)
        } else {
            body[..at]
                .char_indices()
                .rev()
                .nth(width / 4)
                .map_or(0, |(i, c)| i + c.len_utf8())
        };
        let end = body[start..]
            .char_indices()
            .nth(width)
            .map_or(body.len(), |(i, _)| start + i);
        left = start > 0;
        clipped = left || end < body.len();
        body = &body[start..end];
    }
    ensure!(
        body.len() <= 2 << 20,
        "message exceeds 2 MiB output cap. Use search snippets"
    );
    let mut out = json!({"ref":row.reference,"kind":chat.about.kind.as_str(),"left_clipped":left,"time":iso(row.time)?,"who":row.who,"text":body,"clipped":clipped,"state":"deleted"});
    if row.who != "title" {
        out["type"] = json!(row.kind.as_str());
    }
    if let Some(to) = &row.to {
        out["to"] = json!(to);
    }
    Ok(out)
}
fn about(chat: &Chat) -> Value {
    let about = &chat.about;
    let mut result = json!({
        "title": about.title, "app": about.app.as_str(), "kind": about.kind.as_str(),
        "project": about.project, "provider": about.provider, "model": about.model,
        "state": "deleted"
    });
    if let Some(branch) = &about.git.branch {
        result["branch"] = json!(branch);
    }
    if !about.git.pull_requests.is_empty() {
        result["pull_requests"] = json!(about.git.pull_requests);
    }
    result
}
fn extend(row: &mut Value, more: Value) {
    if let (Value::Object(row), Value::Object(more)) = (row, more) {
        row.extend(more);
    }
}
fn coverage(db: &store::Reader) -> Result<Value> {
    let searched = if db.has_searchable()? {
        vec!["t3"]
    } else {
        vec![]
    };
    Ok(json!({
        "searched": searched,
        "unavailable": [],
        "not_read": [],
        "saved_only": true,
        "saved_at": db.saved_at()?.map(iso).transpose()?,
    }))
}
fn run(a: Args) -> Result<Value> {
    let (_, db) = store::places(a.home, a.db)?;
    match a.action {
        Action::Read(a) => read::read(&db, &a),
        Action::Search(a) => search::search(&db, a),
        Action::Mcp => unreachable!("main serves it"),
    }
}
fn now() -> Result<i64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64)
}
fn print_json(value: &Value) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    serde_json::to_writer(&mut out, value)?;
    writeln!(out)
}

fn json_error(error: impl std::fmt::Display) -> ! {
    let _ = print_json(&json!({"error": error.to_string(), "results": []}));
    std::process::exit(1)
}

fn main() {
    if let Err(err) = cli() {
        if err.kind() != std::io::ErrorKind::BrokenPipe {
            eprintln!("error: {err}");
        }
        std::process::exit(1);
    }
}

fn cli() -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--worker-scheduler")) {
        std::process::exit(i32::from(service::serve().is_err()));
    }
    if std::env::args_os().len() == 1 {
        return Args::command().print_help();
    }
    let args = Args::try_parse().unwrap_or_else(|err| {
        // Parsing failed before clap could return the global output flag.
        let mut options = std::env::args_os().skip(1).take_while(|arg| arg != "--");
        if err.use_stderr() && options.any(|arg| arg == "--json") {
            json_error(err);
        }
        err.exit()
    });
    if let Args {
        action: Action::Mcp,
        home,
        db,
        ..
    } = args
    {
        std::process::exit(i32::from(mcp::Server { home, db }.serve().is_err()));
    }
    unsafe {
        // SQLite counts its memory under one lock, which the threads would wait for most of
        // the time. Nothing uses the count.
        rusqlite::ffi::sqlite3_config(rusqlite::ffi::SQLITE_CONFIG_MEMSTATUS, 0);
        libc::nice(10);
        let mut limits = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if libc::getrlimit(libc::RLIMIT_AS, &mut limits) == 0 {
            limits.rlim_cur = limits.rlim_cur.min(3 << 30);
            libc::setrlimit(libc::RLIMIT_AS, &limits);
        }
    }
    let json = args.json;
    match run(args) {
        Ok(value) if json => print_json(&value),
        Ok(value) => output::plain(&value),
        Err(err) if json => json_error(format_args!("{err:#}")),
        Err(err) => {
            eprintln!("error: {err:#}");
            std::process::exit(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minute_bounds_are_exact_instants() -> Result<()> {
        let expected = stamp("2026-12-17T14:00:00Z")?;
        for input in [
            "2026-12-17T09:00-05:00",
            "2026-12-17T19:30+05:30",
            "2026-12-17T14:00Z",
            "2026-12-17T14:00",
            "2026-12-17T14:00:00",
        ] {
            assert_eq!(bound(input, false)?, expected, "{input}");
            assert_eq!(bound(input, true)?, expected, "{input}");
        }
        assert_eq!(bound("2026-12-17T14:00:00.123Z", true)?, expected + 123);
        assert_eq!(
            bound("2026-12-17", true)? - bound("2026-12-17", false)?,
            86_399_999
        );
        for invalid in [
            "2026-12-17T24:00",
            "2026-12-17T09:60Z",
            "2026-12-17T09:00-05:99",
        ] {
            assert!(bound(invalid, false).is_err(), "{invalid}");
        }
        Ok(())
    }
}
