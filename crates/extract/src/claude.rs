use crate::{
    logs::{self, Line, State, Used},
    record, tools,
    unknown::{has_any_text, looks_like_prose, Unknown},
    About, Found, LogMetadata, Originals, Reading,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};
use store::{App, ChatKind, EntryKind, SourceId, Tokens, Who};

pub fn open(home: &Path) -> Result<Option<Box<dyn Originals>>> {
    let folder = home.join(".claude/projects");
    Ok(folder
        .try_exists()?
        .then(|| Box::new(Claude { folder }) as _))
}

/// T3 compacts a long chat in a copy of it, and goes on in that copy if the chat is used again.
/// Until then, the copy has this title and no answer of its own, and T3 says nothing about it.
const COMPACTION: &str = "T3 Code (background compaction)";

const LEFT_OUT: &[&str] = &[
    "agent-color",
    "agent-name",
    "agent-setting",
    "ai-title",
    "attribution-snapshot",
    "bridge-session",
    "content-replacement",
    "custom-title",
    "file-history-delta",
    "file-history-snapshot",
    "last-prompt",
    "marble-origami-commit",
    "marble-origami-snapshot",
    "mode",
    "permission-mode",
    "pr-link",
    "progress",
    "queue-operation",
    "relocated",
    "speculation-accept",
    "summary",
    "system",
    "tag",
    "worktree-state",
];
const PARTS_LEFT_OUT: &[&str] = &[
    "compaction",
    "document",
    "image",
    "redacted_thinking",
    "search_result",
    "server_tool_use",
    "thinking",
    "tool_reference",
    "tool_result",
    "tool_use",
];
/// Only an attachment that somebody typed has these. The others are Claude Code's own reminders.
const OF_TYPED_ATTACHMENTS: &[&str] = &["prompt", "commandMode", "source_uuid", "origin"];

fn check(record: &Value, unknown: &mut Unknown) {
    let (kind, message) = (&record["type"], &record["message"]);
    let attachment = &record["attachment"];
    match kind.as_str() {
        Some("user" | "assistant") => {
            unknown.check_content(&[kind], &message["content"], PARTS_LEFT_OUT);
        }
        Some("attachment") if attachment["type"] == "queued_command" => unknown.check_content(
            &[kind, &attachment["type"]],
            &attachment["prompt"],
            PARTS_LEFT_OUT,
        ),
        Some("attachment") => {
            let of_typed = |key: &&str| attachment.get(key).is_some();
            let typed = !attachment.is_object() || OF_TYPED_ATTACHMENTS.iter().any(of_typed);
            if typed && looks_like_prose(record) {
                unknown.add(&[kind, &attachment["type"]]);
            }
        }
        Some(name)
            if name.starts_with("api-request-") || crate::claude_records::KINDS.contains(&name) =>
        {
            unknown.add(&[kind])
        }
        Some(kind) if LEFT_OUT.contains(&kind) => {}
        _ if !message.is_null() || looks_like_prose(record) => unknown.add(&[kind]),
        _ => {}
    }
}

struct Claude {
    folder: PathBuf,
}

impl Originals for Claude {
    fn store(&self) -> App {
        App::Claude
    }

    fn list(&self) -> Result<Vec<Found>> {
        Ok(self.list_with_copies()?.0)
    }

    fn list_with_copies(&self) -> Result<(Vec<Found>, Vec<Found>)> {
        let mut logs = BTreeMap::new();
        let mut copies = vec![];
        logs::find(&self.folder, &id, &mut logs, &mut copies)?;
        Ok((
            logs::found(App::Claude, logs),
            logs::found(App::Claude, copies),
        ))
    }

    fn log_metadata(&self, original: &Found) -> Result<LogMetadata> {
        let Some(owner) = session(&original.id) else {
            return Ok(LogMetadata {
                kind: ChatKind::Main,
                started_by: None,
                project: None,
                split_from: None,
            });
        };
        let path = Path::new(&original.location);
        let parent = starter(path, &beside(path), owner);
        Ok(LogMetadata {
            kind: ChatKind::Subagent,
            started_by: Some(parent),
            project: None,
            split_from: None,
        })
    }

    fn read(&self, original: &Found, read_up_to: Option<&str>) -> Result<Reading> {
        let path = Path::new(&original.location);
        let mut news = logs::read::<Chat>(&original.id, path, read_up_to)?;
        if !news.whole && news.state().branched {
            news = logs::read::<Chat>(&original.id, path, None)?;
        }
        let hidden = std::mem::take(&mut news.state().hidden);
        let lines: HashSet<_> = news
            .places
            .iter()
            .filter(|place| hidden.contains(&place.id))
            .map(|place| place.line.clone())
            .collect();
        if !lines.is_empty() {
            let visible = |reference: &str| {
                !lines.contains(reference)
                    && !reference
                        .rsplit_once('T')
                        .is_some_and(|(line, _)| lines.contains(line))
            };
            (news.entries, news.superseded) = news
                .entries
                .into_iter()
                .partition(|e| visible(&e.reference));
            news.active
                .retain(|(line, _)| !lines.contains(&format!("{}.L{line}", original.id)));
            news.places.retain(|place| !hidden.contains(&place.id));
        }
        if news
            .unknown
            .iter()
            .any(|k| crate::claude_records::KINDS.contains(&k.as_str()))
        {
            let checks = std::mem::take(&mut news.state().checks);
            let verified = checks.verified(original, &lines);
            news.unknown.retain(|kind| {
                (!news.whole && kind == "call-started") || !verified.contains(kind.as_str())
            });
        }
        let about = beside(path);
        let session = session(&original.id);
        let starter = session.clone().map(|owner| starter(path, &about, owner));
        // The log itself doesn't say which of them a subagent works for.
        let (session, to) = (session.map(|s| s.to_string()), starter.as_ref());
        for entry in news
            .entries
            .iter_mut()
            .chain(&mut news.superseded)
            .filter(|e| e.to.is_some() && e.to == session)
        {
            entry.to = to.map(|s| s.to_string());
        }
        let chat = news.state();
        let about = About {
            git: Default::default(),
            kind: match starter {
                Some(_) => ChatKind::Subagent,
                None => ChatKind::Main,
            },
            title: chat
                .title
                .clone()
                .or_else(|| about["description"].as_str().map(str::to_owned)),
            project: chat.project.clone(),
            provider: Some("claude".into()),
            model: chat.model.clone(),
            started_by: match &chat.title {
                Some(title) if title == COMPACTION && chat.used.tokens() == Tokens::default() => {
                    split_from(path, &original.id)
                }
                _ => starter,
            },
            same_chat: vec![],
            finished: None,
            tokens: chat.used.tokens(),
        };
        let split_from = chat
            .split_from
            .clone()
            .map(|id| SourceId::new(App::Claude, id));
        Ok(Reading {
            lines: Some(news.lines()),
            read_up_to: news.read_up_to()?,
            superseded: news.superseded,
            entries: news.entries,
            unknown: news.unknown,
            whole: news.whole,
            active: news.active.into_iter().map(|(_, time)| time).collect(),
            ran: vec![],
            places: news.places,
            split_from,
            about,
        })
    }

    fn is_gone(&self, original: &Found) -> Result<bool> {
        let path = Path::new(&original.location);
        let project = path
            .strip_prefix(&self.folder)
            .ok()
            .and_then(|p| p.iter().next());
        match project {
            Some(project) => logs::is_gone(&self.folder.join(project), path),
            None => Ok(false),
        }
    }
}

/// A subagent's number is only unique within its session, so its ID names that as well.
pub(super) fn id(path: &Path, stem: &str) -> Option<String> {
    let Some(folder) = path.ancestors().find(|a| a.ends_with("subagents")) else {
        return Some(stem.to_owned());
    };
    let session = folder.parent()?.file_name()?.to_str()?;
    Some(format!("{stem}@{session}"))
}

/// Beside the logs of a workflow's agents. Claude Code keeps their results in it to resume the
/// workflow, and nobody says anything there.
fn is_journal(id: &SourceId) -> bool {
    id.id.starts_with("journal@")
}

pub(super) fn session(id: &SourceId) -> Option<SourceId> {
    let (_, session) = id.id.split_once('@')?;
    Some(SourceId::new(App::Claude, session))
}

fn starter(log: &Path, about: &Value, owner: SourceId) -> SourceId {
    if let Some(agent) = about["parentAgentId"].as_str() {
        let name = format!("agent-{agent}");
        if log.with_file_name(format!("{name}.jsonl")).is_file() {
            return SourceId::new(App::Claude, format!("{name}@{}", owner.id));
        }
    }
    owner
}

/// Claude encodes the project path in the directory below .claude/projects.
pub fn claude_project_matches(log: &Path, project: &Path) -> Option<bool> {
    if !project.is_absolute() {
        return Some(false);
    }
    let Some(folder) = log.ancestors().find_map(|dir| {
        dir.parent()?
            .ends_with(".claude/projects")
            .then_some(dir.file_name()?.to_str()?)
    }) else {
        return Some(false);
    };
    let encode = |path: &Path| {
        path.components()
            .collect::<PathBuf>()
            .to_string_lossy()
            .trim_end_matches('/')
            .replace(|c: char| !c.is_ascii_alphanumeric(), "-")
    };
    let prefix = encode(project);
    if prefix.is_empty() || folder == prefix {
        return Some(true);
    }
    if !folder
        .strip_prefix(&prefix)
        .is_some_and(|tail| tail.starts_with('-'))
    {
        return Some(false);
    }
    // Claude encodes both /app/ios and /app-ios as -app-ios.
    let prefix = logs::reader(log).ok()?.take(64 * 1024);
    for line in prefix.lines() {
        let record: Value = serde_json::from_str(&line.ok()?).ok()?;
        if let Some(cwd) = record["cwd"].as_str() {
            let cwd = Path::new(cwd);
            return (encode(cwd) == folder).then(|| cwd.starts_with(project));
        }
    }
    None
}

fn split_from(log: &Path, own: &SourceId) -> Option<SourceId> {
    let lines = BufReader::new(File::open(log).ok()?).lines();
    let mut records = lines.map_while(Result::ok).filter_map(|line| {
        let record: Value = serde_json::from_str(&line).ok()?;
        matches!(record["type"].as_str(), Some("user" | "assistant")).then_some(record)
    });
    let first = records.next()?;
    let from = first["forkedFrom"]["sessionId"].as_str()?;
    (from != own.id).then(|| SourceId::new(App::Claude, from))
}

fn beside(log: &Path) -> Value {
    let name = log.file_name().and_then(|n| logs::stem(n.to_str()?));
    name.and_then(|name| fs::read(log.with_file_name(format!("{name}.meta.json"))).ok())
        .and_then(|about| serde_json::from_slice(&about).ok())
        .unwrap_or_default()
}

#[derive(Serialize, Deserialize, Default)]
struct Chat {
    #[serde(default)]
    split_from: Option<String>,
    title: Option<String>,
    project: Option<String>,
    model: Option<String>,
    used: Used,
    turns: Vec<Turn>,
    #[serde(skip)]
    hidden: HashSet<String>,
    #[serde(skip)]
    branched: bool,
    asked: BTreeMap<String, Asked>,
    #[serde(skip)]
    checks: crate::claude_records::Checks,
}

#[derive(Serialize, Deserialize)]
struct Turn {
    parent: Option<String>,
    prompt: String,
    #[serde(skip)]
    replies: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
enum Asked {
    Question,
    Plan,
}

impl State for Chat {
    const VERSION: u32 = 16;

    fn decode(raw: &[u8], unknown: &mut Unknown) -> serde_json::Result<Value> {
        match serde_json::from_slice::<crate::unique::Unique>(raw) {
            Ok(record) => Ok(record.0),
            Err(_) => {
                let record = serde_json::from_slice(raw)?;
                unknown.add(&[&json!("ambiguous-record")]);
                Ok(record)
            }
        }
    }

    fn record(&mut self, record: &Value, line: &mut Line) -> Result<()> {
        self.checks.observe(record, line.source, line.number);
        if !is_journal(line.source)
            || record["type"]
                .as_str()
                .is_some_and(|k| k.starts_with("api-request"))
        {
            check(record, line.unknown);
        }
        let text = |v: &Value| v.as_str().map(str::to_owned);
        if let Some(title) = text(&record["customTitle"]).or_else(|| text(&record["aiTitle"])) {
            self.title = Some(title);
        }
        if self.project.is_none() {
            self.project = text(&record["cwd"]);
        }
        let starter = session(line.source);
        let session = starter.as_ref().unwrap_or(line.source);
        // Older logs hold the work of subagents among their own.
        let subagent = starter.is_some() || record["isSidechain"] == true;
        // A chat that was split off starts with a copy of the other one. Claude Code marks
        // the copied lines. The desktop app leaves the other session's ID in them.
        line.copied_from = [&record["forkedFrom"]["sessionId"], &record["sessionId"]]
            .into_iter()
            .find_map(Value::as_str)
            .filter(|from| *from != session.id)
            .map(|from| SourceId::new(App::Claude, from));
        if self.split_from.is_none() {
            self.split_from = line.copied_from.as_ref().map(|from| from.id.clone());
        }
        line.id = text(&record["uuid"]);
        if !subagent {
            self.track(record, line.id.as_deref());
        }
        // Claude Code gives a copied line a new ID, and names the one it had. The desktop app
        // leaves the old one, and copies the logs of subagents as well, under the same number.
        line.copy_of = match text(&record["forkedFrom"]["messageUuid"]) {
            Some(id) => line.copied_from.clone().map(|from| (from, id)),
            None => line
                .copied_from
                .clone()
                .zip(line.id.clone())
                .map(|(from, id)| match line.source.id.split_once('@') {
                    Some((agent, _)) => {
                        let agent = format!("{agent}@{}", from.id);
                        (SourceId::new(App::Claude, agent), id)
                    }
                    None => (from, id),
                }),
        };
        if record["type"] == "assistant" && line.copied_from.is_none() {
            self.count(&record["message"]);
        }

        if let Some((role, body)) = record::message(record) {
            let who = match role {
                "agent" => Who::Agent,
                "human" if subagent => Who::AgentBrief,
                "human" => Who::Human,
                _ => Who::Injected,
            };
            if who != Who::Injected || !record::boilerplate(&body) {
                let to = (who == Who::AgentBrief).then(|| line.source.to_string());
                let source = line.source.to_string();
                if let Some(entry) = line.message(who, EntryKind::Message, body) {
                    if let Some(id) = record["message"]["id"].as_str().filter(|_| role == "agent") {
                        entry.native_id =
                            crate::link::identity(&source, id, false, EntryKind::Message);
                    }
                    entry.queued = record["type"] == "attachment";
                    entry.to = to;
                }
            }
        }

        // Other kinds of records repeat parts of these.
        if !matches!(record["type"].as_str(), Some("user" | "assistant")) {
            return Ok(());
        }
        let parts = record["message"]["content"].as_array();
        for (n, part) in parts.into_iter().flatten().enumerate() {
            match part["type"].as_str() {
                Some("tool_use" | "server_tool_use") => self.call(n + 1, part, line),
                Some("tool_result") => self.result(n + 1, part, &record["toolUseResult"], line),
                _ => {}
            }
        }
        Ok(())
    }
}

impl Chat {
    fn track(&mut self, record: &Value, id: Option<&str>) {
        if record["subtype"] == "compact_boundary" || record["isCompactSummary"] == true {
            self.turns.clear();
            return;
        }
        let Some(id) = id else { return };
        let content = &record["message"]["content"];
        let prompt = record["type"] == "user"
            && record["isMeta"] != true
            && (content.is_string()
                || content.as_array().is_some_and(|parts| {
                    parts.iter().any(|p| p["type"] == "text")
                        && !parts.iter().any(|p| p["type"] == "tool_result")
                }));
        if prompt {
            let parent = match record.get("parentUuid") {
                Some(Value::Null) => None,
                Some(Value::String(parent)) => Some(parent.clone()),
                _ => {
                    self.turns.clear();
                    return;
                }
            };
            // Only sibling prompts replace a turn. Parallel tool calls and their results
            // can share a parent without changing the conversation.
            if let Some(index) = self.turns.iter().rposition(|t| t.parent == parent) {
                if self.turns[index].prompt == id {
                    return;
                }
                self.branched = true;
                for turn in self.turns.drain(index..) {
                    self.hidden.insert(turn.prompt);
                    self.hidden.extend(turn.replies);
                }
            }
            self.turns.push(Turn {
                parent,
                prompt: id.to_owned(),
                replies: vec![],
            });
        } else if let Some(turn) = self.turns.last_mut() {
            turn.replies.push(id.to_owned());
        }
    }

    /// Every part of a reply has a line of its own, and each repeats what the reply used.
    fn count(&mut self, reply: &Value) {
        let (Some(id), Some(model)) = (reply["id"].as_str(), reply["model"].as_str()) else {
            return;
        };
        // Written by Claude Code itself, such as the notice that a limit was reached.
        if model == "<synthetic>" {
            return;
        }
        self.model = Some(model.to_owned());
        let used = |key: &str| reply["usage"][key].as_i64().unwrap_or(0);
        let input = used("input_tokens") + used("cache_creation_input_tokens");
        let now = [
            used("cache_read_input_tokens"),
            input,
            used("output_tokens"),
        ];
        self.used.add(id, now);
    }

    fn call(&mut self, n: usize, call: &Value, line: &mut Line) {
        let input = &call["input"];
        let tool = call["name"].as_str().unwrap_or("tool");
        let words = |key: &str| input[key].as_str().unwrap_or_default().to_owned();
        let mut ask = |what| {
            let id = call["id"].as_str().unwrap_or_default();
            self.asked.insert(id.to_owned(), what);
        };
        let mut who = Who::Agent;
        let mut to = None;
        let (kind, text) = match tool {
            "AskUserQuestion" => {
                ask(Asked::Question);
                (EntryKind::Question, tools::questions(&input["questions"]))
            }
            "ExitPlanMode" => {
                ask(Asked::Plan);
                (EntryKind::Plan, words("plan"))
            }
            "SubagentHandback" => {
                to = session(line.source).map(|id| id.to_string());
                (EntryKind::Message, words("message"))
            }
            "StructuredOutput" => {
                to = session(line.source).map(|id| id.to_string());
                (EntryKind::Message, tools::fields(input).unwrap_or_default())
            }
            "mcp__ccd_session__start_session" => {
                who = Who::AgentBrief;
                to = Some(words("title"));
                (
                    EntryKind::Message,
                    words("prompt") + "\n\n" + &words("background"),
                )
            }
            "mcp__ccd_turn__wrap_up" => {
                let ask = json!([{ "question": input["ask"], "options": input["actions"] }]);
                let text = words("recap") + "\n\n" + &tools::questions(&ask);
                (EntryKind::Shown, text.trim().to_owned())
            }
            "PushNotification" => (EntryKind::Shown, words("message")),
            _ if tool.ends_with("__send_to_user") => (EntryKind::Shown, words("message")),
            _ => (
                EntryKind::Shown,
                tools::shown(tool, input).unwrap_or_default(),
            ),
        };
        if text.trim().is_empty() {
            line.did_something_unsaved();
            let is_unread = match tool {
                "SubagentHandback" => has_any_text(input),
                "AskUserQuestion" => has_any_text(&input["questions"]),
                "ExitPlanMode" => has_any_text(&input["plan"]),
                "ReportFindings" => has_any_text(&input["findings"]),
                "PushNotification" | "SendUserFile" => has_any_text(input),
                _ => tool.ends_with("__send_to_user") && has_any_text(input),
            };
            if is_unread {
                line.unknown.add(&[&"tool".into(), &tool.into()]);
            }
        } else if let Some(entry) = line.part(n, &call["id"], who, kind, text) {
            entry.to = to;
        }
    }

    fn result(&mut self, n: usize, result: &Value, details: &Value, line: &mut Line) {
        let id = result["tool_use_id"].as_str().unwrap_or_default();
        let asked = self.asked.remove(id);
        let output = record::blocks(&result["content"]).unwrap_or_default();
        let refused = result["is_error"] == true;
        let said = match asked {
            _ if refused && output.starts_with("The user doesn't want to") => output
                .split_once("the user said:\n")
                .map(|(_, said)| said.to_owned()),
            Some(Asked::Question) if !refused => {
                let questions = details["questions"].as_array().into_iter().flatten();
                let answers: Vec<_> = questions
                    .filter_map(|q| {
                        let question = q["question"].as_str()?;
                        let mut text = tools::answered(question, details["answers"].get(question)?);
                        if let Some(notes) = details["annotations"][question]["notes"].as_str() {
                            text = format!("{text}\n{notes}");
                        }
                        Some(text)
                    })
                    .collect();
                match answers.is_empty() {
                    true => Some(output),
                    false => Some(answers.join("\n\n")),
                }
            }
            Some(Asked::Plan) if !refused => Some("[Approved the plan]".to_owned()),
            _ => None,
        };
        if let Some(said) = said {
            let call = &result["tool_use_id"];
            line.part(n, call, Who::Human, EntryKind::Answer, said);
        }
    }
}

#[cfg(test)]
#[path = "claude_tests.rs"]
mod tests;
