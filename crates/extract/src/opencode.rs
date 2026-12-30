//! OpenCode's sessions.
//!
//! They are in `session_v2`. The messages of a session that OpenCode carried over from its earlier
//! tables hold their parts themselves, while the parts of newer ones have a table of their own.

use crate::{
    database::{news, Database, Placed, Table},
    record, tools,
    unknown::{has_any_text, looks_like_prose, version, Unknown},
    About, Found, Originals, Reading,
};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{cell::RefCell, collections::BTreeSet, path::Path};
use store::{Activity, App, ChatKind, Entry, EntryKind, SourceId, Tokens, Who};

const VERSION: u32 = 9;

/// Left out: what OpenCode writes for itself, and what a command that the person ran printed.
/// `synthetic`, `system` and `skill` are for the model only.
const MESSAGES: &str = "
    SELECT rowid, json_array(id, type, seq, time_created, time_updated, data,
        (SELECT json_group_array(json_array(ordinal, data) ORDER BY ordinal)
         FROM session_part WHERE message_id = m.id AND type = 'text'))
    FROM session_message m WHERE session_id = ?1 AND type NOT IN ('agent-switched',
        'model-switched', 'location-switched', 'synthetic', 'system', 'skill', 'shell',
        'compaction', 'idle')
    ORDER BY rowid";
const PARTS: &str = "
    SELECT p.rowid, json_array(p.message_id, p.ordinal, p.type, p.time_created,
        p.time_updated, p.data)
    FROM session_part p JOIN session_message m ON m.id = p.message_id
    WHERE p.session_id = ?1 AND (p.type NOT IN ('text', 'reasoning')
        OR p.type = 'text' AND m.type = 'user') ORDER BY p.rowid";

const BRIEF: &str = "[T3 Code: the agent in T3 thread ";
const REPORTS: &str = "Delegated task node:";

pub fn open(home: &Path) -> Result<Option<Box<dyn Originals>>> {
    let db = Database::at(home.join(".local/share/opencode/opencode.db"))?;
    Ok(db.map(|db| Box::new(OpenCode { db }) as _))
}

struct OpenCode {
    db: Database,
}

impl Originals for OpenCode {
    fn store(&self) -> App {
        App::OpenCode
    }

    fn list(&self) -> Result<Vec<Found>> {
        self.db.read(|db| {
            let mut sessions = db.prepare("SELECT id FROM session_v2 ORDER BY id")?;
            let found = sessions.query_map([], |r| {
                let id: String = r.get(0)?;
                Ok(Found {
                    id: SourceId::new(App::OpenCode, id.clone()),
                    location: id,
                })
            })?;
            Ok(found.collect::<rusqlite::Result<_>>()?)
        })
    }

    fn read(&self, original: &Found, read_up_to: Option<&str>) -> Result<Reading> {
        self.db
            .read(|db| read_session(db, &original.location, read_up_to))
    }

    fn is_gone(&self, _: &Found) -> Result<bool> {
        Ok(true)
    }
}

fn read_session(db: &Connection, id: &str, read_up_to: Option<&str>) -> Result<Reading> {
    let about = about(db, id)?;
    let revert = Revert::read(db, id)?;
    let session = Session {
        revert,
        db,
        source: SourceId::new(App::OpenCode, id).to_string(),
        started: about.started_by.is_some(),
        active: RefCell::default(),
        unknown: RefCell::default(),
    };
    session.unknown.borrow_mut().check_tables(db, |table| {
        ["session_v", "session_message_v", "session_part_v"]
            .iter()
            .any(|name| version(table, name).is_some_and(|(_, rest)| rest.is_empty()))
            && table != "session_v2"
    })?;
    let tables = [
        Table {
            rows: MESSAGES,
            entries: &|row| session.message(row),
        },
        Table {
            rows: PARTS,
            entries: &|row| session.part(row),
        },
    ];
    // Undo and redo can change only the session, leaving every message intact.
    let boundary = format!(
        "{:x}:",
        Sha256::digest(serde_json::to_vec(&session.revert)?)
    );
    let saved = read_up_to.and_then(|s| s.strip_prefix(&boundary));
    let news = news(db, VERSION, id, &tables, saved)?;
    Ok(Reading {
        ran: vec![],
        superseded: vec![],
        unknown: session.unknown.into_inner().0,
        places: vec![],
        split_from: None,
        entries: news.entries,
        whole: news.whole,
        lines: None,
        read_up_to: boundary + &news.read_up_to,
        active: session.active.into_inner(),
        about,
    })
}

fn about(db: &Connection, id: &str) -> Result<About> {
    db.prepare_cached(
        "SELECT parent_id, title, directory, model, tokens_cache_read,
                tokens_input + tokens_cache_write, tokens_output + tokens_reasoning
         FROM session_v2 WHERE id = ?1",
    )?
    .query_row([id], |r| {
        let parent: Option<String> = r.get(0)?;
        let model: Option<String> = r.get(3)?;
        let model: Value = model
            .and_then(|m| serde_json::from_str(&m).ok())
            .unwrap_or_default();
        let text = |key: &str| model[key].as_str().map(str::to_owned);
        Ok(About {
            git: Default::default(),
            kind: match parent {
                Some(_) => ChatKind::Subagent,
                None => ChatKind::Main,
            },
            title: r.get(1)?,
            project: r.get(2)?,
            provider: text("providerID"),
            model: text("id"),
            started_by: parent.map(|id| SourceId::new(App::OpenCode, id)),
            same_chat: vec![],
            finished: None,
            // OpenCode counts what was thought apart from what was said, and what went
            // into the cache apart from the rest that had not been in there.
            tokens: Tokens {
                cached_in: r.get(4)?,
                uncached_in: r.get(5)?,
                output: r.get(6)?,
            },
        })
    })
    .optional()?
    .context("the session is gone")
}

#[derive(Default, serde::Serialize)]
struct Revert {
    hidden: BTreeSet<String>,
    partial: Option<(String, i64)>,
}

impl Revert {
    fn marker(db: &Connection, session: &str) -> Result<Option<String>> {
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('session_v2') WHERE name = 'revert')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(None);
        }
        Ok(db.query_row(
            "SELECT revert FROM session_v2 WHERE id = ?1",
            [session],
            |r| r.get(0),
        )?)
    }

    fn read(db: &Connection, session: &str) -> Result<Self> {
        let mut cut = Self::default();
        let Some(raw) = Self::marker(db, session)? else {
            return Ok(cut);
        };
        let marker: Value = serde_json::from_str(&raw)?;
        let Some(id) = marker["messageID"].as_str() else {
            return Ok(cut);
        };
        let mut stmt =
            db.prepare_cached("SELECT id FROM session_message WHERE session_id = ?1 ORDER BY seq")?;
        let mut rows = stmt.query([session])?;
        let mut found = false;
        while let Some(row) = rows.next()? {
            let message: String = row.get(0)?;
            found |= message == id;
            if found {
                cut.hidden.insert(message);
            }
        }
        let Some(part) = marker["partID"].as_str().filter(|_| found) else {
            return Ok(cut);
        };
        let ordinal: Option<i64> = db
            .query_row(
                "SELECT ordinal FROM session_part WHERE message_id = ?1 AND
                (json_extract(data, '$.id') = ?2 OR type || ':' || ordinal = ?2)
             UNION ALL
             SELECT p.key FROM session_message m, json_each(m.data, '$.content') p
             WHERE m.id = ?1 AND (json_extract(p.value, '$.id') = ?2
                OR json_extract(p.value, '$.type') || ':' || p.key = ?2) LIMIT 1",
                (id, part),
                |r| r.get(0),
            )
            .optional()?;
        if let Some(n) = ordinal {
            cut.hidden.remove(id);
            cut.partial = Some((id.to_owned(), n));
        }
        Ok(cut)
    }

    fn end(&self, id: &str) -> i64 {
        self.partial
            .as_ref()
            .filter(|(message, _)| message == id)
            .map_or(i64::MAX, |(_, n)| *n)
    }
}

struct Session<'a> {
    revert: Revert,
    db: &'a Connection,
    source: String,
    started: bool,
    active: RefCell<Activity>,
    unknown: RefCell<Unknown>,
}

impl Session<'_> {
    fn check_part(&self, role: &Value, kind: &Value, part: &Value) {
        let is_read = match kind.as_str() {
            Some("text") => part["text"].is_string(),
            Some("tool" | "reasoning") => true,
            _ => false,
        };
        if !is_read && has_any_text(part) {
            self.unknown.borrow_mut().add(&[role, kind]);
        }
    }

    fn can_read_or_note_unknown(&self, id: &str, role: &Value, message: &Value) -> Result<bool> {
        if matches!(role.as_str(), Some("user" | "assistant")) {
            return Ok(true);
        }
        let has_parts = || {
            let sql = "SELECT EXISTS (SELECT 1 FROM session_part WHERE message_id = ?1)";
            self.db.query_row(sql, [id], |r| r.get::<_, bool>(0))
        };
        let in_place = has_any_text(&message["text"]) || has_any_text(&message["content"]);
        if in_place || looks_like_prose(message) || has_parts()? {
            self.unknown.borrow_mut().add(&[role]);
        }
        Ok(false)
    }

    fn message(&self, row: i64) -> Result<Vec<Placed>> {
        let (id, role, seq, time, data): (String, String, i64, i64, String) = self
            .db
            .prepare_cached(
                "SELECT id, type, seq, time_created, data FROM session_message WHERE rowid = ?1",
            )?
            .query_row([row], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
        if self.revert.hidden.contains(&id) {
            return Ok(vec![]);
        }
        let end = self.revert.end(&id);
        let place = (time, seq);
        let message: Value = serde_json::from_str(&data).with_context(|| id.clone())?;
        let kind = Value::from(role.as_str());
        if !self.can_read_or_note_unknown(&id, &kind, &message)? {
            return Ok(vec![]);
        }
        let is_whole = match role.as_str() {
            "user" => message["text"].is_string(),
            _ => message["content"].is_array(),
        };
        if !is_whole {
            self.unknown.borrow_mut().add(&[&kind]);
        }
        if role == "user" {
            let text = message["text"].as_str().unwrap_or_default();
            return self.said(place, &id, &role, text.to_owned());
        }
        let parts = message["content"].as_array().map_or(&[][..], Vec::as_slice);
        let parts = &parts[..parts.len().min(end as usize)];
        for part in parts {
            self.check_part(&kind, &part["type"], part);
        }
        let mut texts: Vec<String> = parts
            .iter()
            .filter(|p| p["type"] == "text")
            .filter_map(|p| Some(p["text"].as_str()?.to_owned()))
            .collect();
        let mut stored = self.db.prepare_cached(
            "SELECT data FROM session_part
             WHERE message_id = ?1 AND type = 'text' AND ordinal < ?2 ORDER BY ordinal",
        )?;
        for data in stored.query_map((&id, end), |r| r.get::<_, String>(0))? {
            let part: Value = serde_json::from_str(&data?).with_context(|| id.clone())?;
            self.check_part(&kind, &"text".into(), &part);
            texts.extend(part["text"].as_str().map(str::to_owned));
        }
        let mut entries = self.said(place, &id, &role, texts.join("\n"))?;
        for (n, part) in parts.iter().enumerate() {
            if part["type"] == "tool" {
                entries.extend(self.called(place, &format!("{id}-{n}"), part)?);
            }
        }
        if end == i64::MAX && !message["error"]["message"].is_null() {
            let ended = message["time"]["completed"].as_i64().unwrap_or(time);
            entries.extend(self.error((ended, seq), &id, &message["error"]["message"]));
        }
        Ok(entries)
    }

    fn error(&self, place: (i64, i64), id: &str, message: &Value) -> Option<Placed> {
        let text = message.as_str().filter(|text| !text.trim().is_empty())?;
        let position = format!("{id}-error");
        let (who, kind) = (Who::Injected, EntryKind::Shown);
        Some(self.entry(place, &position, who, kind, text.to_owned()))
    }

    fn part(&self, row: i64) -> Result<Vec<Placed>> {
        let (id, ordinal, seq, time, data, role, kind): (
            String,
            i64,
            i64,
            i64,
            String,
            String,
            String,
        ) = self
            .db
            .prepare_cached(
                "SELECT p.message_id, p.ordinal, m.seq, p.time_created, p.data, m.type, p.type
                 FROM session_part p JOIN session_message m ON m.id = p.message_id
                 WHERE p.rowid = ?1",
            )?
            .query_row([row], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            })?;
        if self.revert.hidden.contains(&id) || ordinal >= self.revert.end(&id) {
            return Ok(vec![]);
        }
        let position = format!("{id}-{ordinal}");
        let part: Value = serde_json::from_str(&data).with_context(|| position.clone())?;
        if kind != "tool" {
            if has_any_text(&part) {
                self.unknown.borrow_mut().add(&[&role.into(), &kind.into()]);
            }
            return Ok(vec![]);
        }
        self.called((time, seq), &position, &part)
    }

    fn said(
        &self,
        place: (i64, i64),
        position: &str,
        role: &str,
        text: String,
    ) -> Result<Vec<Placed>> {
        let from_an_agent = match role {
            "user" if text.starts_with(BRIEF) => Some(Who::AgentBrief),
            "user" if text.starts_with(REPORTS) => Some(Who::Agent),
            _ => None,
        };
        let (who, text) = record::classify(role, text);
        let who = who.parse()?;
        if text.trim().is_empty() || who == Who::Injected && record::boilerplate(&text) {
            return Ok(vec![]);
        }
        let from_an_agent = match who {
            Who::Human if self.started => Some(Who::AgentBrief),
            _ => from_an_agent,
        };
        let who = from_an_agent.unwrap_or(who);
        let copied_from = record::handed_over(&text);
        let mut entry = self.entry(place, position, who, EntryKind::Message, text);
        entry.1.native_id =
            crate::link::identity(&self.source, position, false, EntryKind::Message);
        entry.1.copied_from = copied_from;
        entry.1.to = from_an_agent.map(|_| self.source.clone());
        Ok(vec![entry])
    }

    fn called(&self, place: (i64, i64), position: &str, part: &Value) -> Result<Vec<Placed>> {
        let state = &part["state"];
        let id = part["id"].as_str();
        let call_entry = |place, position: &str, kind, text| {
            let mut placed = self.entry(place, position, Who::Agent, kind, text);
            placed.1.native_id =
                id.and_then(|id| crate::link::identity(&self.source, id, true, kind));
            placed
        };
        let name = part["name"].as_str();
        if name.is_none() || state["input"].is_null() && state["status"] != "pending" {
            self.unknown.borrow_mut().add(&[&"tool".into()]);
        }
        let name = name.unwrap_or("tool");
        let time = |of: &str| part["time"][of].as_i64();
        let started = (time("created").unwrap_or(place.0), place.1);
        if name.ends_with("send_to_user") {
            if let Some(shown) = state["input"]["message"].as_str() {
                return Ok(vec![call_entry(
                    started,
                    position,
                    EntryKind::Shown,
                    shown.into(),
                )]);
            }
            if has_any_text(&state["input"]) && state["status"] != "streaming" {
                self.unknown
                    .borrow_mut()
                    .add(&[&"tool".into(), &name.into()]);
            }
        }
        let status = state["status"].as_str().unwrap_or_default();
        self.active.borrow_mut().add(started.0);
        let mut entries = vec![];
        // A session that was carried over can still call it task.
        if matches!(name, "task" | "subagent") && status == "completed" {
            let result = match state["output"].as_str() {
                Some(output) => output.to_owned(),
                None => {
                    let mut unknown = self.unknown.borrow_mut();
                    unknown.check_content(
                        &[&"tool".into(), &name.into()],
                        &state["content"],
                        &["file"],
                    );
                    record::blocks(&state["content"]).unwrap_or_default()
                }
            };
            if let Some(report) = tools::report(&result) {
                let mut entry = call_entry(
                    (time("completed").unwrap_or(started.0), place.1),
                    &format!("{position}-report"),
                    EntryKind::Message,
                    report.to_owned(),
                );
                entry.1.to = Some(self.source.clone());
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    fn entry(
        &self,
        place: (i64, i64),
        position: &str,
        who: Who,
        kind: EntryKind,
        text: String,
    ) -> Placed {
        let entry = Entry {
            reference: format!("{}.{position}", self.source),
            time: place.0,
            who,
            to: None,
            kind,
            text,
            queued: false,
            copied_from: None,
            native_id: None,
            same_as: vec![],
        };
        (place, entry)
    }
}

#[cfg(test)]
#[path = "opencode_tests.rs"]
mod tests;
