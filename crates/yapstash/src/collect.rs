use crate::{about, args::Search, extend, history::Chat, iso, render, Filter, Row as Found, Scope};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const PAGE_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Page { limit: usize, full: bool },
    Count,
    Ranked { limit: usize, replies: bool },
}

struct Row {
    value: Result<Value>,
    reference: String,
    tally: Tally,
}
struct Tally {
    queued: bool,
    hits: Vec<usize>,
}

pub fn fits(rows: usize, bytes: usize, size: usize) -> bool {
    rows == 0 || bytes + size <= PAGE_BYTES
}
fn text_len(row: &Value) -> usize {
    row["text"].as_str().map_or(0, str::len)
}

pub struct Part {
    mode: Mode,
    rows: Vec<Row>,
    bytes: usize,
    next: Option<String>,
    count: usize,
    queued: usize,
    terms: Vec<usize>,
    last: Option<(i64, String)>,
    replies: Vec<i64>,
    pub damaged: BTreeSet<String>,
}

/// The threads that a search couldn't read in full.
#[derive(Default)]
pub struct Skipped(Vec<Value>);

impl Skipped {
    /// Gives any other error back, because it isn't about this chat alone.
    pub fn add(&mut self, chat: &Chat, error: anyhow::Error) -> Result<()> {
        if !error.is::<store::Unreadable>() {
            return Err(error);
        }
        let why = format!("{error:#}");
        self.0.extend(chat.sources.iter().map(
            |thread| json!({ "chat": thread.to_string(), "title": chat.about.title, "error": why }),
        ));
        Ok(())
    }

    pub fn describe(self, out: &mut Value) {
        if !self.0.is_empty() {
            out["complete"] = json!(false);
            out["unreadable_chats"] = Value::Array(self.0);
        }
    }
}

impl Part {
    pub fn reply(&mut self, time: i64) {
        self.replies.push(time);
    }
    fn tally(&mut self, tally: &Tally) {
        self.count += 1;
        self.queued += usize::from(tally.queued);
        for &hit in &tally.hits {
            self.terms[hit] += 1;
        }
    }

    pub fn push(&mut self, chat: &Chat, row: Found, hits: Vec<usize>, f: &Filter) -> Result<bool> {
        let tally = Tally {
            queued: row.queued,
            hits,
        };
        let Mode::Page { limit, full } = self.mode else {
            if self.last.as_ref().is_none_or(|(time, _)| row.time >= *time) {
                self.last = Some((row.time, row.reference));
            }
            self.tally(&tally);
            return Ok(true);
        };
        let mut value = None;
        if self.rows.len() < limit {
            let mut shown = render(chat, &row, full, f);
            if let (Scope::Titles, Ok(shown)) = (f.scope, &mut shown) {
                extend(shown, about(chat));
            }
            let size = shown.as_ref().map_or(0, text_len);
            if fits(self.rows.len(), self.bytes, size) {
                self.bytes += size;
                value = Some(shown);
            }
        }
        let Some(value) = value else {
            self.next = Some(row.reference);
            return Ok(false);
        };
        let usable = value.is_ok();
        self.rows.push(Row {
            value,
            reference: row.reference,
            tally,
        });
        Ok(usable)
    }
}

fn term_map<'a>(f: &'a Filter, counts: &[usize]) -> BTreeMap<&'a str, usize> {
    f.terms
        .iter()
        .map(String::as_str)
        .zip(counts.iter().copied())
        .collect()
}

#[derive(Default)]
struct Totals {
    messages: usize,
    chats: usize,
    terms: Vec<usize>,
    per_source: BTreeMap<&'static str, usize>,
    queued: usize,
}

pub struct Results {
    mode: Mode,
    totals: Totals,
    rows: Vec<Value>,
    bytes: usize,
    ranking: Vec<(usize, Value)>,
    visited: usize,
    damaged: BTreeSet<String>,
    pub skipped: Skipped,
}

impl Results {
    pub fn new(a: &Search, f: &Filter) -> Self {
        let mode = if a.by_chat {
            Mode::Ranked {
                limit: a.limit.unwrap_or(usize::MAX),
                replies: f.replies,
            }
        } else if a.count {
            Mode::Count
        } else {
            Mode::Page {
                limit: a.limit.unwrap_or(30),
                full: a.full,
            }
        };
        Self {
            mode,
            totals: Totals {
                terms: vec![0; f.terms.len()],
                ..Totals::default()
            },
            rows: vec![],
            bytes: 0,
            ranking: vec![],
            visited: 0,
            damaged: BTreeSet::new(),
            skipped: Skipped::default(),
        }
    }

    pub fn part(&self) -> Part {
        Part {
            mode: self.mode,
            rows: vec![],
            bytes: 0,
            next: None,
            count: 0,
            queued: 0,
            terms: vec![0; self.totals.terms.len()],
            last: None,
            replies: vec![],
            damaged: BTreeSet::new(),
        }
    }

    pub fn merge(&mut self, chat: &Chat, mut part: Part, f: &Filter) -> Result<Option<String>> {
        self.visited += 1;
        self.damaged.append(&mut part.damaged);
        let mut next = None;
        if let Mode::Page { limit, .. } = self.mode {
            for row in std::mem::take(&mut part.rows) {
                if self.rows.len() >= limit {
                    next = Some(row.reference);
                    break;
                }
                let value = row.value?;
                let size = text_len(&value);
                if !fits(self.rows.len(), self.bytes, size) {
                    next = Some(row.reference);
                    break;
                }
                self.bytes += size;
                self.rows.push(value);
                part.tally(&row.tally);
            }
            next = next.or(part.next.take());
        }
        let t = &mut self.totals;
        t.queued += part.queued;
        for (all, n) in t.terms.iter_mut().zip(&part.terms) {
            *all += n;
        }
        if part.count > 0 {
            t.messages += part.count;
            t.chats += 1;
            *t.per_source.entry(chat.about.app.as_str()).or_default() += part.count;
        }
        if let Some((time, reference)) = part.last {
            if let Mode::Ranked { replies, .. } = self.mode {
                let mut row = json!({
                    "chat": chat.key(), "messages": part.count, "last_ref": reference, "last_time": iso(time)?
                });
                extend(&mut row, about(chat));
                if replies {
                    row["assistants_after_last_human"] =
                        json!(part.replies.iter().filter(|t| **t > time).count());
                }
                if part.terms.len() > 1 {
                    row["terms"] = json!(term_map(f, &part.terms));
                }
                self.ranking.push((part.count, row));
            }
        }
        Ok(next)
    }

    pub fn finish(
        mut self,
        mut out: Value,
        f: &Filter,
        resumed: bool,
        next: Option<String>,
    ) -> Result<Value> {
        let totals = self.totals;
        let entire = !resumed && next.is_none();
        if let Mode::Ranked { limit, .. } = self.mode {
            self.ranking
                .sort_by_key(|(count, _)| std::cmp::Reverse(*count));
            self.rows
                .extend(self.ranking.into_iter().take(limit).map(|(_, row)| row));
        }
        out["complete"] = json!(next.is_none());
        out["visited_groups"] = json!(self.visited);
        out["next_cursor"] = json!(next);
        out["returned"] = json!(self.rows.len());
        out["scope"] = json!(f.scope.label());
        if entire {
            out["by_source"] = json!(totals.per_source);
            out["typed_while_agent_worked"] = json!(totals.queued);
            if matches!(self.mode, Mode::Ranked { .. }) {
                out["omitted_groups"] = json!(totals.chats - self.rows.len());
            }
            out[f.scope.count_key()] = json!(totals.messages);
            out["chat_count"] = json!(totals.chats);
            if totals.terms.len() > 1 {
                out["terms"] = json!(term_map(f, &totals.terms));
            }
        } else {
            out["page_messages"] = json!(totals.messages);
        }
        if !self.damaged.is_empty() {
            out["unreadable_records"] = json!(self.damaged);
        }
        self.skipped.describe(&mut out);
        out["results"] = Value::Array(self.rows);
        Ok(out)
    }
}
