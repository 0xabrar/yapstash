use crate::{
    database::{news, Database, Placed, Table},
    record, tools,
    unknown::{has_any_text, looks_like_prose, version, Unknown},
    About, Found, Originals, Reading,
};
use anyhow::{Context, Result};
use chrono::DateTime;
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::LazyLock,
};
use store::{
    Activity, App, ChatKind, Entry, EntryKind, Finished, FinishedHow, SourceId, Tokens, Who,
};

const VERSION: u32 = 13;

/// Whether T3 hides an item, as its `createOrchestrationV2TurnItemVisibility` decides: everything
/// of a run that was undone, and a queued message whose run never started. What an interrupted run
/// or a replaced attempt already said stays. A redo or a start shows the items again without
/// touching them, so this is part of what tells a row apart from an earlier read.
fn hidden(item: &str) -> String {
    format!(
        "EXISTS (
        SELECT 1 FROM orchestration_v2_projection_runs r
        WHERE r.thread_id = {item}.thread_id AND r.run_id = {item}.run_id
          AND CASE
            WHEN r.status = 'rolled_back' THEN 1
            WHEN r.status = 'queued' OR r.status = 'cancelled'
                AND json_extract(r.payload_json, '$.startedAt') IS NULL
            THEN {item}.type = 'user_message' AND CASE WHEN json_valid({item}.payload_json)
                THEN json_extract({item}.payload_json, '$.inputIntent') = 'queued_turn' END
          END)"
    )
}

const MESSAGE_RUN_ROLLED_BACK: &str = "EXISTS (
        SELECT 1 FROM orchestration_v2_projection_runs r
        WHERE r.thread_id = m.thread_id AND r.run_id = m.run_id AND r.status = 'rolled_back')";

/// A message has its number from an item that can be added after it. The items are looked up
/// together, because SQLite would read all of them again for every message.
static MESSAGES: LazyLock<String> = LazyLock::new(|| {
    let hidden = hidden("t");
    format!(
        "
    SELECT m.rowid, m.message_id || ' ' || m.updated_at || ' ' || octet_length(m.payload_json) ||
        ' ' || json_quote(json_extract(m.payload_json, '$.nativeItemRef')) ||
        ' ' || coalesce(i.signature, {MESSAGE_RUN_ROLLED_BACK})
    FROM orchestration_v2_projection_messages m
    LEFT JOIN (SELECT json_extract(payload_json, '$.messageId') AS message_id,
                      group_concat(json_array(ordinal, provider_thread_id,
                          json_extract(payload_json, '$.nativeItemRef'), {hidden})) AS signature
               FROM orchestration_v2_projection_turn_items t
               WHERE thread_id = ?1 AND type IN ('user_message', 'assistant_message')
                 AND json_valid(payload_json)
               GROUP BY 1) i USING (message_id)
    WHERE m.thread_id = ?1 ORDER BY m.rowid"
    )
});

/// Left out: messages, which have their own table. Thinking. Checkpoints, which are copies of
/// files. A notification repeats a message, an interrupt's result repeats its request, and a
/// compaction says only that there was one. A question can have its answers in another table.
static ITEMS: LazyLock<String> = LazyLock::new(|| {
    let hidden = hidden("i");
    format!(
        "
    SELECT rowid, turn_item_id || ' ' || coalesce(provider_thread_id, '') || ' ' ||
        json_quote(json_extract(payload_json, '$.nativeItemRef')) || ' ' || updated_at || ' ' || status || ' ' ||
        octet_length(payload_json) || ' ' || {hidden} || ' ' ||
        CASE type WHEN 'user_input_request' THEN
            coalesce((SELECT octet_length(payload_json)
                      FROM orchestration_v2_projection_runtime_requests
                      WHERE runtime_request_id = json_extract(i.payload_json, '$.requestId')), '')
        ELSE '' END
    FROM orchestration_v2_projection_turn_items i
    WHERE thread_id = ?1 AND type NOT IN ('user_message', 'assistant_message', 'reasoning',
        'checkpoint', 'notification', 'run_interrupt_result', 'compaction')
    ORDER BY rowid"
    )
});

static MISSING_VISIBLE_TEXT: LazyLock<String> = LazyLock::new(|| {
    let (item, brief) = (hidden("i"), hidden("c"));
    format!(
        "
    SELECT DISTINCT type, NULL FROM orchestration_v2_projection_turn_items i
    WHERE thread_id = ?1 AND type IN ('user_message', 'assistant_message')
      AND json_valid(payload_json)
      AND trim(coalesce(json_extract(payload_json, '$.text'), ''), char(9, 10, 13, 32)) <> ''
      AND NOT {item}
      AND NOT EXISTS (
        SELECT 1 FROM orchestration_v2_projection_messages m
        WHERE m.message_id = json_extract(i.payload_json, '$.messageId')
          AND json_extract(m.payload_json, '$.text') <> '')
    UNION ALL
    SELECT type, payload_json FROM orchestration_v2_projection_turn_items i
    WHERE thread_id = ?1 AND type = 'subagent' AND json_valid(payload_json)
      AND trim(coalesce(json_extract(payload_json, '$.prompt'), ''), char(9, 10, 13, 32)) <> ''
      AND NOT {item}
      AND NOT EXISTS (
        SELECT 1 FROM orchestration_v2_projection_turn_items c
        WHERE c.thread_id = json_extract(i.payload_json, '$.childThreadId')
          AND c.type = 'user_message' AND NOT {brief})"
    )
});

const CONTEXT_LEFT_OUT: &[&str] = &[
    "element",
    "environment",
    "file",
    "image",
    "mention",
    "response",
    "skill",
    "terminal",
    "thread",
];

const READ_OR_ONLY_TOOL_ACTIVITY: &[&str] = &[
    "approval_request",
    "command_execution",
    "dynamic_tool",
    "error",
    "feedback_request",
    "file_change",
    "file_search",
    "fork",
    "handoff",
    "handoff_request",
    "link_request",
    "run_interrupt_request",
    "secret_request",
    "subagent",
    "system_notice",
    "thread_created",
    "todo_list",
    "web_search",
];

/// An attempt can retain a native ID after its provider thread moves to a copy.
/// The attempt's provider is an instance name.
/// A NULL driver means cleanup must protect the ID without assigning it to a chat.
pub const T3_ATTEMPTS: &str = "
    SELECT thread_id, session, payload_json,
        CASE
            WHEN driver <> payload_driver OR driver <> ref_driver OR payload_driver <> ref_driver THEN NULL
            WHEN provider IN ('claudeAgent', 'codex', 'opencode') THEN
                CASE WHEN coalesce(driver, payload_driver, ref_driver, provider) = provider THEN provider END
            ELSE coalesce(driver, payload_driver, ref_driver)
        END AS driver
    FROM (
        SELECT a.thread_id, a.provider, a.payload_json,
               CASE WHEN json_type(a.payload_json, '$.nativeThreadId') = 'text'
                     AND trim(json_extract(a.payload_json, '$.nativeThreadId'), char(9,10,13,32)) <> ''
                    THEN json_extract(a.payload_json, '$.nativeThreadId') END AS session,
               p.driver,
               json_extract(p.payload_json, '$.driver') AS payload_driver,
               json_extract(p.payload_json, '$.nativeThreadRef.driver') AS ref_driver
        FROM orchestration_v2_projection_run_attempts a
        LEFT JOIN orchestration_v2_projection_provider_threads p
          ON p.thread_id = a.thread_id
         AND p.provider_thread_id = json_extract(a.payload_json, '$.providerThreadId')
    )";

/// The provider can fill in a session ID after writing the items that use it.
static PROVIDERS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "
    SELECT 0, json_group_array(json_array(thread, driver, session)) FROM (
        SELECT provider_thread_id AS thread,
               json_extract(payload_json, '$.nativeThreadRef.driver') AS driver,
               json_extract(payload_json, '$.nativeThreadRef.nativeId') AS session
        FROM orchestration_v2_projection_provider_threads WHERE thread_id = ?1
        UNION
        SELECT NULL, driver, session FROM ({T3_ATTEMPTS}) WHERE thread_id = ?1 AND session IS NOT NULL
    ) WHERE EXISTS (
        SELECT 1 FROM orchestration_v2_projection_turn_items
        WHERE thread_id = ?1 AND json_valid(payload_json)
          AND json_extract(payload_json, '$.nativeItemRef.nativeId') IS NOT NULL
        UNION ALL
        SELECT 1 FROM orchestration_v2_projection_messages
        WHERE thread_id = ?1 AND json_extract(payload_json, '$.nativeItemRef.nativeId') IS NOT NULL
    )"
    )
});

pub fn open(home: &Path) -> Result<Option<Box<dyn Originals>>> {
    let folder = home.join(".t3/userdata");
    let Some(db) = Database::at(folder.join("statev2.sqlite"))? else {
        return Ok(None);
    };
    Ok(Some(Box::new(T3 { db, folder })))
}

struct T3 {
    db: Database,
    folder: PathBuf,
}

impl T3 {
    /// T3 began a new file for its chats before, and left the old one where it was.
    fn check_newer(&self, db: &Connection, unknown: &mut Unknown) -> Result<()> {
        for file in std::fs::read_dir(&self.folder)? {
            let name = file?.file_name().to_string_lossy().into_owned();
            if version(&name, "statev").is_some_and(|(n, rest)| n > 2 && rest == ".sqlite") {
                unknown.add(&[&name.into()]);
            }
        }
        unknown.check_tables(db, |table| {
            version(table, "orchestration_v")
                .is_some_and(|(n, rest)| n > 2 && rest.starts_with("_projection_"))
        })
    }
}

impl Originals for T3 {
    fn store(&self) -> App {
        App::T3
    }

    fn list(&self) -> Result<Vec<Found>> {
        self.db.read(|db| {
            let mut threads = db.prepare(
                "SELECT thread_id FROM orchestration_v2_projection_threads
                 WHERE deleted_at IS NULL ORDER BY thread_id",
            )?;
            let found = threads.query_map([], |r| {
                let id: String = r.get(0)?;
                Ok(Found {
                    id: SourceId::new(App::T3, id.clone()),
                    location: id,
                })
            })?;
            Ok(found.collect::<rusqlite::Result<_>>()?)
        })
    }

    fn read(&self, original: &Found, read_up_to: Option<&str>) -> Result<Reading> {
        self.db.read(|db| {
            let id = &original.location;
            let about = about(db, id)?;
            let thread = Thread {
                db,
                id,
                source: original.id.to_string(),
                sessions: &about.same_chat,
                started_by: about.started_by.as_ref().map(SourceId::to_string),
                active: RefCell::default(),
                ran: RefCell::default(),
                unknown: RefCell::default(),
            };
            self.check_newer(db, &mut thread.unknown.borrow_mut())?;
            thread.check_messages()?;
            let tables = [
                Table {
                    rows: &PROVIDERS,
                    entries: &|_| Ok(vec![]),
                },
                Table {
                    rows: &MESSAGES,
                    entries: &|row| thread.message(row),
                },
                Table {
                    rows: &ITEMS,
                    entries: &|row| thread.item(row),
                },
            ];
            let news = news(db, VERSION, id, &tables, read_up_to)?;
            Ok(Reading {
                superseded: vec![],
                unknown: thread.unknown.into_inner().0,
                entries: news.entries,
                places: vec![],
                split_from: None,
                whole: news.whole,
                lines: None,
                read_up_to: news.read_up_to,
                active: thread.active.into_inner(),
                ran: thread.ran.into_inner(),
                about,
            })
        })
    }

    fn is_gone(&self, _: &Found) -> Result<bool> {
        Ok(true)
    }

    fn finish_after_removal(&self, id: &str, saved: Finished) -> Result<Option<Finished>> {
        self.db.read(|db| {
            let mut query = db.prepare_cached(
                "SELECT archived_at, payload_json, deleted_at FROM orchestration_v2_projection_threads
                 WHERE thread_id = ?1",
            )?;
            let mut rows = query.query([id])?;
            let Some(row) = rows.next()? else {
                return Ok(Some(saved));
            };
            if row.get::<_, Option<String>>(2)?.is_none() {
                anyhow::bail!("thread {id} reappeared during sync");
            }
            let thread = serde_json::from_str(&row.get::<_, String>(1)?)?;
            let finish = t3_finished(db, id, row.get(0)?, &thread)?;
            Ok(finish.map(|new| if new.at > saved.at { new } else { saved }))
        })
    }
}

fn kind(thread: &str) -> ChatKind {
    if thread.starts_with("thread:delegated-task:") {
        ChatKind::Delegate
    } else if thread.starts_with("thread:subagent:") {
        ChatKind::Subagent
    } else {
        ChatKind::Main
    }
}

fn millis(date: &str) -> Result<i64> {
    let date = DateTime::parse_from_rfc3339(date).with_context(|| format!("date {date:?}"))?;
    Ok(date.timestamp_millis())
}

/// When T3 last settled a thread by itself. It dates `settledAt` to when the thread was last used.
fn settled_by_itself(db: &Connection, id: &str) -> Result<Option<i64>> {
    let mut accepted = db.prepare_cached(
        "SELECT max(accepted_at) FROM orchestration_command_receipts
         WHERE aggregate_kind = 'thread' AND aggregate_id = ?1
         AND command_type = 'thread.auto-settle' AND status = 'accepted'",
    )?;
    let at: Option<String> = accepted.query_row([id], |r| r.get(0))?;
    at.as_deref().map(millis).transpose()
}

/// The finish date used both while the thread is live and after it disappears from T3.
pub fn t3_finished(
    db: &Connection,
    id: &str,
    archived_at: Option<String>,
    thread: &Value,
) -> Result<Option<Finished>> {
    if let Some(at) = archived_at {
        return Ok(Some(Finished {
            at: millis(&at)?,
            how: FinishedHow::Archived,
        }));
    }
    let unvisited = thread["historyOrigin"] == "v1_import" && thread["lastVisitedAt"].is_null();
    if thread["settledOverride"] != "settled" || unvisited {
        return Ok(None);
    }
    let Some(settled) = thread["settledAt"].as_str() else {
        return Ok(None);
    };
    let settled = millis(settled)?;
    match &thread["unsettledAt"] {
        Value::Null => {}
        Value::String(at) if millis(at).is_ok_and(|at| at < settled) => {}
        _ => return Ok(None),
    }
    Ok(Some(Finished {
        at: settled.max(settled_by_itself(db, id)?.unwrap_or(i64::MIN)),
        how: FinishedHow::Settled,
    }))
}

fn about(db: &Connection, id: &str) -> Result<About> {
    let (title, project, archived_at, payload) = db
        .prepare_cached(
            "SELECT t.title, p.title, t.archived_at, t.payload_json
             FROM orchestration_v2_projection_threads t
             LEFT JOIN projection_projects p USING (project_id)
             WHERE t.thread_id = ?1 AND t.deleted_at IS NULL",
        )?
        .query_row([id], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .optional()?
        .context("the thread is gone")?;
    let thread: Value = serde_json::from_str(&payload)?;
    let text = |v: &Value| v.as_str().map(str::to_owned);
    let finished = t3_finished(db, id, archived_at, &thread)?;
    let parent = thread["lineage"]["parentThreadId"].as_str();
    let mut same_chat = sessions(db, id)?;
    if let (true, Some(parent)) = (same_chat.is_empty(), parent) {
        same_chat.extend(claude_launches(db, parent, Some(id))?.remove(id).flatten());
    }
    let requests = thread["pullRequests"]
        .as_array()
        .into_iter()
        .flatten()
        .chain([&thread["linkedPullRequest"], &thread["branchPullRequest"]]);
    let git = store::Git {
        branch: text(&thread["branch"]).filter(|s| {
            !s.is_empty()
                && !s.contains([':', '?'])
                && !s.contains(char::is_whitespace)
                && !s.contains(char::is_control)
        }),
        pull_requests: requests
            .filter_map(|p| p["url"].as_str()?.parse().ok())
            .collect(),
    };
    Ok(About {
        git,
        kind: kind(id),
        title,
        project,
        provider: text(&thread["modelSelection"]["instanceId"])
            .or_else(|| text(&thread["providerInstanceId"])),
        model: text(&thread["modelSelection"]["model"]),
        started_by: parent.map(|id| SourceId::new(App::T3, id)),
        same_chat,
        finished,
        tokens: Tokens::default(),
    })
}

fn native(provider: Option<&str>) -> Option<App> {
    match provider? {
        "claudeAgent" => Some(App::Claude),
        "codex" => Some(App::Codex),
        "opencode" => Some(App::OpenCode),
        _ => None,
    }
}

fn sessions(db: &Connection, thread: &str) -> Result<Vec<SourceId>> {
    let mut statement = db.prepare_cached(
        "SELECT json_extract(payload_json, '$.nativeThreadRef.driver'),
                json_extract(payload_json, '$.nativeThreadRef.nativeId')
         FROM orchestration_v2_projection_provider_threads WHERE thread_id = ?1
         ORDER BY json_extract(payload_json, '$.createdAt'), provider_thread_id",
    )?;
    let mut rows = statement.query([thread])?;
    let mut found = vec![];
    while let Some(row) = rows.next()? {
        let Some(id) = row.get::<_, Option<String>>(1)? else {
            continue;
        };
        let Some(store) = native(row.get::<_, Option<String>>(0)?.as_deref()) else {
            continue;
        };
        found.push(SourceId::new(store, id));
    }
    let mut statement = db.prepare_cached(&format!(
        "SELECT DISTINCT driver, session FROM ({T3_ATTEMPTS}) WHERE thread_id = ?1 AND session IS NOT NULL ORDER BY session"
    ))?;
    let mut rows = statement.query([thread])?;
    while let Some(row) = rows.next()? {
        let store = native(row.get::<_, Option<String>>(0)?.as_deref());
        if let (Some(store), Some(id)) = (store, row.get::<_, Option<String>>(1)?) {
            let id = SourceId::new(store, id);
            if !found.contains(&id) {
                found.push(id);
            }
        }
    }
    Ok(found)
}

/// Claude keeps native subagent logs under the session that launched them.
/// A provider thread can move or switch sessions after that run.
fn claude_launches(
    db: &Connection,
    parent: &str,
    child: Option<&str>,
) -> Result<BTreeMap<String, Option<SourceId>>> {
    let mut stmt = db.prepare_cached(&format!(
        "SELECT DISTINCT json_extract(i.payload_json, '$.childThreadId'),
                json_extract(i.payload_json, '$.nativeItemRef.nativeId'),
                CASE WHEN i.run_id IS NULL THEN json_extract(p.payload_json, '$.nativeThreadRef.nativeId')
                     ELSE (
                         SELECT min(a.session) FROM ({T3_ATTEMPTS}) a
                         WHERE a.thread_id IN (i.thread_id, p.thread_id)
                           AND json_extract(a.payload_json, '$.runId') = i.run_id
                           AND json_extract(a.payload_json, '$.providerThreadId') = i.provider_thread_id
                           AND (a.session IS NOT NULL OR json_extract(a.payload_json, '$.status') = 'completed'
                                OR json_extract(a.payload_json, '$.startedAt') IS NOT NULL
                                OR json_extract(a.payload_json, '$.providerTurnId') IS NOT NULL)
                         HAVING count(*) = count(a.session) AND count(DISTINCT a.session) = 1
                           AND count(*) = count(CASE WHEN a.driver = 'claudeAgent' THEN 1 END)
                     ) END
         FROM orchestration_v2_projection_turn_items i
         LEFT JOIN orchestration_v2_projection_provider_threads p USING (provider_thread_id)
         WHERE i.thread_id = ?1 AND i.type = 'subagent'
           AND (?2 IS NULL OR json_extract(i.payload_json, '$.childThreadId') = ?2)
           AND json_extract(i.payload_json, '$.origin') = 'provider_native'
           AND coalesce(json_extract(i.payload_json, '$.nativeItemRef.driver'),
                        json_extract(i.payload_json, '$.driver'),
                        json_extract(p.payload_json, '$.nativeThreadRef.driver')) = 'claudeAgent'"
    ))?;
    let mut rows = stmt.query((parent, child))?;
    let mut launches = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let id = row.get::<_, Option<String>>(0)?.unwrap_or_default();
        let agent: Option<String> = row.get(1)?;
        let session: Option<String> = row.get(2)?;
        let log = agent.zip(session).and_then(|(agent, session)| {
            if id.trim().is_empty() || agent.trim().is_empty() || session.trim().is_empty() {
                return None;
            }
            Some(SourceId::new(
                App::Claude,
                format!("agent-{agent}@{session}"),
            ))
        });
        // DISTINCT removes identical launches. Any other second match conflicts.
        launches
            .entry(id)
            .and_modify(|value| *value = None)
            .or_insert(log);
    }
    Ok(launches)
}

struct Thread<'a> {
    db: &'a Connection,
    id: &'a str,
    source: String,
    sessions: &'a [SourceId],
    started_by: Option<String>,
    active: RefCell<Activity>,
    ran: RefCell<Vec<(SourceId, String)>>,
    unknown: RefCell<Unknown>,
}

impl Thread<'_> {
    fn provider(
        &self,
        provider_thread: Option<&str>,
        native_ref: &Value,
    ) -> Result<Option<SourceId>> {
        let source = if let Some(thread) = provider_thread {
            let payload: Option<String> = self
                .db
                .prepare_cached(
                    "SELECT payload_json FROM orchestration_v2_projection_provider_threads
                 WHERE thread_id = ?1 AND provider_thread_id = ?2",
                )?
                .query_row([self.id, thread], |r| r.get(0))
                .optional()?;
            let Some(payload) = payload else {
                return Ok(None);
            };
            let data: Value = serde_json::from_str(&payload)?;
            let session = &data["nativeThreadRef"];
            let (Some(app), Some(id)) = (
                native(session["driver"].as_str()),
                session["nativeId"].as_str(),
            ) else {
                return Ok(None);
            };
            SourceId::new(app, id)
        } else if let [only] = self.sessions {
            only.clone()
        } else {
            return Ok(None);
        };
        if !native_ref["driver"].is_null()
            && native(native_ref["driver"].as_str()) != Some(source.store)
        {
            return Ok(None);
        }
        Ok(Some(source))
    }

    fn message(&self, row: i64) -> Result<Vec<Placed>> {
        let (id, role, created_at, payload, undone): (String, String, String, String, bool) = self
            .db
            .prepare_cached(&format!(
                "SELECT message_id, role, created_at, payload_json, {MESSAGE_RUN_ROLLED_BACK}
                 FROM orchestration_v2_projection_messages m WHERE rowid = ?1"
            ))?
            .query_row([row], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
        let (ordinal, provider, item, count): (
            Option<i64>,
            Option<String>,
            Option<String>,
            i64,
        ) = self
            .db
            .prepare_cached(&format!(
                "SELECT min(ordinal) FILTER (WHERE NOT {}), provider_thread_id, payload_json, count(*)
                 FROM orchestration_v2_projection_turn_items i
                 WHERE thread_id = ?1 AND type IN ('user_message', 'assistant_message')
                   AND json_valid(payload_json)
                   AND json_extract(payload_json, '$.messageId') = ?2",
                hidden("i")
            ))?
            .query_row([self.id, &id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
        if ordinal.is_none() && (count > 0 || undone) {
            self.active.borrow_mut().add(millis(&created_at)?);
            return Ok(vec![]);
        }
        let message: Value =
            serde_json::from_str(&payload).with_context(|| format!("message {id}"))?;
        let is_role = matches!(role.as_str(), "user" | "assistant" | "system");
        if !message["text"].is_string() || !is_role {
            let mut unknown = self.unknown.borrow_mut();
            unknown.add(&[&"message".into(), &role.as_str().into()]);
        }
        let mut text = message["text"].as_str().unwrap_or_default().to_owned();
        let has_link = |kind| text.contains(&format!("(t3-context://v1/{kind}/"));
        if message["context"].is_null()
            && role == "user"
            && message["createdBy"] != "agent"
            && ["review-comment", "preview-annotation"]
                .iter()
                .any(has_link)
        {
            let mut unknown = self.unknown.borrow_mut();
            unknown.add(&[&"message".into(), &"context".into()]);
        }
        for comment in self.comments(&message["context"]) {
            text = format!("{text}\n\n{comment}").trim_start().to_owned();
        }
        let mut kind = EntryKind::Message;
        let mut to = None;
        let (who, text) = if role == "user" && !message["delegatedCompletion"].is_null() {
            // Put together by T3 from the reports, which are saved in full where each
            // delegate was started. Here the long ones are cut.
            return Ok(vec![]);
        } else if role == "user" && !message["notification"].is_null() {
            // The long ones hold a command's output.
            let notice = match text.contains('\n') {
                true => message["notification"]["summary"]
                    .as_str()
                    .unwrap_or("notice"),
                false => &text,
            };
            (Who::Injected, notice.to_owned())
        } else if role == "user" && message["createdBy"] == "agent" {
            to = Some(self.source.clone());
            (Who::AgentBrief, text)
        } else if let Some(answers) = tools::late_answers(&text).filter(|_| role == "user") {
            kind = EntryKind::Answer;
            (Who::Human, answers)
        } else {
            if id.starts_with("async-answer:") {
                kind = EntryKind::Answer;
            }
            let (who, text) = record::classify(&role, text);
            let who = who.parse()?;
            if who == Who::Injected && record::boilerplate(&text) {
                return Ok(vec![]);
            }
            (who, text)
        };
        if text.trim().is_empty() {
            return Ok(vec![]);
        }
        let position = match ordinal {
            Some(n) => numbered(n),
            None => format!("M{}", &format!("{:x}", Sha256::digest(&id))[..12]),
        };
        let place = (millis(&created_at)?, ordinal.unwrap_or_default());
        let mut placed = self.entry(place, &position, who, to, kind, text);
        if count <= 1 {
            let item: Value = serde_json::from_str(item.as_deref().unwrap_or("null"))?;
            let mut native_ref = &item["nativeItemRef"];
            if !native_ref.is_null()
                && !message["nativeItemRef"].is_null()
                && native_ref["nativeId"] != message["nativeItemRef"]["nativeId"]
            {
                return Ok(vec![placed]);
            }
            if native_ref.is_null() {
                native_ref = &message["nativeItemRef"];
            }
            if let Some(id) = native_ref["nativeId"].as_str() {
                if let Some(source) = self.provider(provider.as_deref(), native_ref)? {
                    let id = match (source.store, who, kind) {
                        (App::Claude | App::OpenCode, Who::Agent, EntryKind::Message)
                            if id.starts_with("msg_") =>
                        {
                            id.strip_suffix(":text:0").unwrap_or(id)
                        }
                        _ => id,
                    };
                    placed.1.native_id =
                        crate::link::identity(&source.to_string(), id, false, kind);
                }
            }
        }
        Ok(vec![placed])
    }

    fn item(&self, row: i64) -> Result<Vec<Placed>> {
        let (ordinal, kind, status, updated_at, payload, provider, hidden): (
            i64,
            String,
            String,
            String,
            String,
            Option<String>,
            bool,
        ) = self
            .db
            .prepare_cached(&format!(
                "SELECT ordinal, type, status, updated_at, payload_json, provider_thread_id, {}
                     FROM orchestration_v2_projection_turn_items i WHERE rowid = ?1",
                hidden("i")
            ))?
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
        let data: Value =
            serde_json::from_str(&payload).with_context(|| format!("item {ordinal}"))?;
        let at = |key: &str| millis(data[key].as_str().unwrap_or(&updated_at));
        let item = Item {
            started: (at("startedAt")?, ordinal),
            ended: (at("completedAt")?, ordinal),
            kind,
            status,
            data,
        };
        let id = item.data["nativeItemRef"]["nativeId"].as_str();
        let id = id.filter(|_| item.kind != "approval_request");
        let source = match id {
            Some(_) => self.provider(provider.as_deref(), &item.data["nativeItemRef"])?,
            None => None,
        };
        let mut entries = match hidden {
            true => vec![],
            false => {
                self.check(&item);
                self.said(&item, source.as_ref())?
            }
        };
        if entries.is_empty() || item.kind == "subagent" {
            self.active.borrow_mut().add(item.started.0);
        }
        if let (Some(id), Some(source)) = (id, source) {
            let id = match id.split_once(':') {
                Some((call, _)) if item.kind == "subagent" => call,
                _ => id,
            };
            if entries.is_empty() {
                self.ran.borrow_mut().push((source.clone(), id.to_owned()));
            }
            for (_, entry) in &mut entries {
                entry.native_id = crate::link::identity(&source.to_string(), id, true, entry.kind);
            }
        }
        Ok(entries)
    }

    fn check_messages(&self) -> Result<()> {
        // An unclaimed log can still be removed with its parent. Hold the
        // parent even if the child has never been linked to its log.
        if claude_launches(self.db, self.id, None)?
            .values()
            .any(Option::is_none)
        {
            self.unknown
                .borrow_mut()
                .add(&[&"subagent".into(), &"session".into()]);
        }
        let mut without = self.db.prepare_cached(&MISSING_VISIBLE_TEXT)?;
        let mut rows = without.query([self.id])?;
        while let Some(row) = rows.next()? {
            if let Some(payload) = row.get::<_, Option<String>>(1)? {
                if remote_brief(&serde_json::from_str(&payload)?).is_some() {
                    continue;
                }
            }
            self.unknown
                .borrow_mut()
                .add(&[&row.get::<_, String>(0)?.into()]);
        }
        Ok(())
    }

    /// What a person wrote on a diff or on a page. The message only has a link to it.
    fn comments(&self, context: &Value) -> Vec<String> {
        let unknown = |kind: &Value| {
            let mut unknown = self.unknown.borrow_mut();
            unknown.add(&[&"message".into(), &"context".into(), kind]);
        };
        let Some(records) = context["records"].as_array() else {
            if looks_like_prose(context) {
                unknown(&Value::Null);
            }
            return vec![];
        };
        let mut comments = vec![];
        for record in records {
            let comment = match record["kind"].as_str() {
                Some("review-comment") => &record["text"],
                Some("preview-annotation") => &record["comment"],
                Some(kind) if CONTEXT_LEFT_OUT.contains(&kind) => continue,
                _ => {
                    // The label is part of the link.
                    let is_new =
                        |(key, value): (&String, &Value)| key != "label" && looks_like_prose(value);
                    if record.as_object().is_some_and(|r| r.iter().any(is_new)) {
                        unknown(&record["kind"]);
                    }
                    continue;
                }
            };
            match comment.as_str() {
                None => unknown(&record["kind"]),
                Some(text) if text.trim().is_empty() => {}
                Some(text) => {
                    let label = record["label"].as_str().unwrap_or_default();
                    comments.push(format!("{label}: {text}"));
                }
            }
        }
        comments
    }

    fn check(&self, item: &Item) {
        let data = &item.data;
        let tool = &data["toolName"];
        let is_read = match item.kind.as_str() {
            "proposed_plan" => data["markdown"].is_string(),
            "user_input_request" => data["questions"].as_array().is_some_and(|questions| {
                let is_asked = |q: &Value| q["id"].is_string() && q["question"].is_string();
                !questions.is_empty() && questions.iter().all(is_asked)
            }),
            "dynamic_tool" => {
                let said_in = match tool.as_str() {
                    Some(tool) if tool.ends_with("send_to_user") => Some("message"),
                    Some("SubagentHandback") => Some("message"),
                    Some("ExitPlanMode") => Some("plan"),
                    _ => None,
                };
                data.get("toolName")
                    .is_some_and(|t| t.is_null() || t.is_string())
                    && data.get("input").is_some_and(|input| {
                        said_in.is_none_or(|key| input[key].is_string() || !has_any_text(input))
                    })
            }
            "subagent" if !data["remoteChild"].is_null() && remote_brief(data).is_none() => false,
            "subagent" => match data.get("result") {
                Some(result) => result.is_null() || result.is_string(),
                None => !has_words_besides(data, &["title", "prompt", "progress"]),
            },
            kind if READ_OR_ONLY_TOOL_ACTIVITY.contains(&kind) => true,
            _ => !data.as_object().is_some_and(|fields| {
                fields.iter().any(|(key, value)| match key.as_str() {
                    "title" => false,
                    "text" | "markdown" | "message" | "content" => has_any_text(value),
                    _ => looks_like_prose(value),
                })
            }),
        };
        if !is_read {
            let mut unknown = self.unknown.borrow_mut();
            unknown.add(&[&item.kind.as_str().into(), tool]);
        }
    }

    fn said(&self, item: &Item, source: Option<&SourceId>) -> Result<Vec<Placed>> {
        let data = &item.data;
        let input = |key: &str| data["input"][key].as_str().unwrap_or_default().to_owned();
        let tool = data["toolName"].as_str().unwrap_or_default();
        let mut said = vec![];
        let mut say = |place: (i64, i64), letter, who, to, kind, text: String| {
            if !text.trim().is_empty() {
                let position = format!("{letter}{}", place.1);
                said.push(self.entry(place, &position, who, to, kind, text));
            }
        };
        match item.kind.as_str() {
            "dynamic_tool" if tool.ends_with("send_to_user") => {
                let (who, kind) = (Who::Agent, EntryKind::Shown);
                say(item.started, 'S', who, None, kind, input("message"));
            }
            "dynamic_tool" if tool == "ExitPlanMode" => {
                let (who, kind) = (Who::Agent, EntryKind::Plan);
                say(item.started, 'P', who, None, kind, input("plan"));
            }
            "dynamic_tool" if tool == "SubagentHandback" => {
                let (who, kind) = (Who::Agent, EntryKind::Message);
                let to = self.started_by.clone();
                say(item.started, 'R', who, to, kind, input("message"));
            }
            "dynamic_tool" if tool == "StructuredOutput" => {
                let to = match source {
                    Some(own) => crate::claude::session(own).map(|id| id.to_string()),
                    None => self.started_by.clone(),
                };
                let text = tools::fields(&data["input"]).unwrap_or_default();
                say(item.started, 'R', Who::Agent, to, EntryKind::Message, text);
            }
            "dynamic_tool" => {
                let text = tools::shown(tool, &data["input"]).unwrap_or_default();
                say(item.started, 'S', Who::Agent, None, EntryKind::Shown, text);
            }
            "secret_request" => {
                let (who, kind) = (Who::Agent, EntryKind::Question);
                say(
                    item.started,
                    'N',
                    who,
                    None,
                    kind,
                    lines(data, &["label", "reason"]),
                );
            }
            "todo_list" => {
                let steps = data["steps"].as_array().into_iter().flatten();
                let steps: Vec<_> = steps.filter_map(|s| s["text"].as_str()).collect();
                let (who, kind) = (Who::Agent, EntryKind::Shown);
                say(item.started, 'N', who, None, kind, steps.join("\n"));
            }
            "error" => {
                let (who, kind) = (Who::Injected, EntryKind::Shown);
                let text = lines(&data["failure"], &["message"]);
                say(item.started, 'N', who, None, kind, text);
            }
            "run_interrupt_request" | "system_notice" => {
                let (who, kind) = (Who::Injected, EntryKind::Shown);
                let text = lines(data, &["title", "message"]);
                say(item.started, 'N', who, None, kind, text);
            }
            "feedback_request" | "handoff_request" | "link_request" => {
                let (who, kind) = (Who::Agent, EntryKind::Shown);
                let text = lines(data, &["title", "message"]);
                say(item.started, 'N', who, None, kind, text);
            }
            "proposed_plan" => {
                let text = data["markdown"].as_str().unwrap_or_default().to_owned();
                say(item.started, 'P', Who::Agent, None, EntryKind::Plan, text);
            }
            "user_input_request" => {
                let (who, kind) = (Who::Agent, EntryKind::Question);
                let questions = tools::questions(&data["questions"]);
                say(item.started, 'Q', who, None, kind, questions);
                // Otherwise the answer arrives as a message.
                if data["responseMode"] != "message" {
                    let (who, kind) = (Who::Human, EntryKind::Answer);
                    say(item.ended, 'A', who, None, kind, self.answers(item)?);
                }
            }
            "subagent" => {
                if let Some(prompt) = remote_brief(data) {
                    say(
                        item.started,
                        'B',
                        Who::AgentBrief,
                        None,
                        EntryKind::Message,
                        prompt.to_owned(),
                    );
                }
                let report = data["result"].as_str().and_then(tools::report);
                let elsewhere = "This agent's report was delivered to ";
                if let Some(report) = report.filter(|r| !r.starts_with(elsewhere)) {
                    let (who, kind) = (Who::Agent, EntryKind::Message);
                    let to = Some(self.source.clone());
                    say(item.ended, 'R', who, to, kind, report.to_owned());
                }
            }
            _ => {}
        }
        Ok(said)
    }

    fn answers(&self, item: &Item) -> Result<String> {
        let (status, item) = (&item.status, &item.data);
        let mut answers = item["questionAnswer"]["answers"].clone();
        let mut request = Value::Null;
        if answers.is_null() {
            let found: Option<String> = self
                .db
                .prepare_cached(
                    "SELECT payload_json FROM orchestration_v2_projection_runtime_requests
                     WHERE runtime_request_id = ?1",
                )?
                .query_row([item["requestId"].as_str()], |r| r.get(0))
                .optional()?;
            if let Some(found) = found {
                request = serde_json::from_str(&found)?;
                answers = request["answers"].clone();
            }
        }
        let asked = item["questions"].as_array().into_iter().flatten();
        // T3 completes a question when it was answered. Up to 0.1.15 it could lose the answer, and
        // then there is nothing left to save.
        let is_read = match &answers {
            Value::Null => {
                let asked = [
                    "title",
                    "questions",
                    "nativeItemRef",
                    "toolIcon",
                    "toolSource",
                ];
                let is_elsewhere = has_words_besides(item, &asked)
                    || !item["questionAnswer"].is_null()
                    || has_words_besides(&request, &["responseCapability", "nativeRequestRef"]);
                status != "completed" || !is_elsewhere
            }
            Value::Object(answers) => answers.iter().all(|(id, answer)| {
                !has_any_text(answer) || asked.clone().any(|q| q["id"] == id.as_str())
            }),
            _ => false,
        };
        if !is_read {
            let mut unknown = self.unknown.borrow_mut();
            unknown.add(&[&"user_input_request".into(), &"answers".into()]);
        }
        let answered: Vec<_> = asked
            .filter_map(|q| {
                let answer = answers.get(q["id"].as_str()?)?;
                Some(tools::answered(q["question"].as_str()?, answer))
            })
            .collect();
        Ok(answered.join("\n\n"))
    }

    fn entry(
        &self,
        place: (i64, i64),
        position: &str,
        who: Who,
        to: Option<String>,
        kind: EntryKind,
        text: String,
    ) -> Placed {
        let entry = Entry {
            reference: format!("{}.{position}", self.source),
            time: place.0,
            who,
            to,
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

// A remote delegate has no local child thread. The parent holds its brief.
fn remote_brief(data: &Value) -> Option<&str> {
    let remote = &data["remoteChild"];
    if data["origin"] == "app_owned"
        && data.get("childThreadId")?.is_null()
        && !remote["environmentId"].as_str()?.trim().is_empty()
        && !remote["threadId"].as_str()?.trim().is_empty()
    {
        data["prompt"].as_str().filter(|s| !s.trim().is_empty())
    } else {
        None
    }
}

fn has_words_besides(data: &Value, known: &[&str]) -> bool {
    data.as_object().into_iter().flatten().any(|(key, value)| {
        !known.contains(&key.as_str())
            && (looks_like_prose(value) || !value.is_string() && has_any_text(value))
    })
}

fn numbered(n: i64) -> String {
    format!("N{n}")
}

struct Item {
    started: (i64, i64),
    ended: (i64, i64),
    kind: String,
    status: String,
    data: Value,
}

fn lines(data: &Value, keys: &[&str]) -> String {
    let lines = keys.iter().filter_map(|key| data[*key].as_str());
    lines.collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
#[path = "t3_tests.rs"]
mod tests;
