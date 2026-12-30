use anyhow::Result;
use extract::Reading;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{collections::BTreeSet, fs};

const CLAUDE: &str = "c1a00000-0000-4000-8000-000000000001";
const CODEX: &str = "01a00000-0000-7000-8000-000000000001";
/// The columns that the readers use, as T3 Code 0.1.18 and OpenCode 2 have them.
const T3_TABLES: &str = "
    CREATE TABLE projection_projects (project_id TEXT PRIMARY KEY, title TEXT);
    CREATE TABLE orchestration_command_receipts (aggregate_kind TEXT, aggregate_id TEXT,
        command_type TEXT, accepted_at TEXT, status TEXT);
    CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY, project_id TEXT,
        title TEXT, archived_at TEXT, deleted_at TEXT, payload_json TEXT);
    CREATE TABLE orchestration_v2_projection_run_attempts (attempt_id TEXT PRIMARY KEY,
        thread_id TEXT, provider TEXT, payload_json TEXT);
    CREATE TABLE orchestration_v2_projection_provider_threads (provider_thread_id TEXT PRIMARY KEY,
        thread_id TEXT, payload_json TEXT, driver TEXT);
    CREATE TABLE orchestration_v2_projection_runs (run_id TEXT PRIMARY KEY, thread_id TEXT,
        status TEXT, payload_json TEXT);
    CREATE TABLE orchestration_v2_projection_messages (message_id TEXT PRIMARY KEY, thread_id TEXT,
        role TEXT, created_at TEXT, updated_at TEXT, payload_json TEXT, run_id TEXT);
    CREATE TABLE orchestration_v2_projection_turn_items (turn_item_id TEXT PRIMARY KEY,
        thread_id TEXT, provider_thread_id TEXT, ordinal INTEGER, type TEXT, status TEXT,
        updated_at TEXT, payload_json TEXT, run_id TEXT);
    CREATE TABLE orchestration_v2_projection_runtime_requests (runtime_request_id TEXT PRIMARY KEY,
        payload_json TEXT);
    INSERT INTO orchestration_v2_projection_threads VALUES ('t1', 'p1', 'T', NULL, NULL, '{}');";
const OPENCODE_TABLES: &str = "
    CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, title TEXT, directory TEXT,
        model TEXT, tokens_input INTEGER, tokens_output INTEGER, tokens_reasoning INTEGER,
        tokens_cache_read INTEGER, tokens_cache_write INTEGER);
    INSERT INTO session_v2 VALUES ('t1', NULL, 'T', '/', '{}', 0, 0, 0, 0, 0);
    CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER,
        time_created INTEGER, time_updated INTEGER, data TEXT);
    CREATE TABLE session_part (message_id TEXT, session_id TEXT, ordinal INTEGER, type TEXT,
        time_created INTEGER, time_updated INTEGER, data TEXT, PRIMARY KEY (message_id, ordinal));";
const WORDS: &str = "These words were planted";

#[derive(Clone, Copy, Debug, PartialEq)]
enum App {
    Claude,
    Codex,
    OpenCode,
    T3,
}

impl App {
    fn is_log(self) -> bool {
        matches!(self, Self::Claude | Self::Codex)
    }
}

struct Log {
    home: tempfile::TempDir,
    app: App,
}

impl Log {
    fn new(app: App, records: &[Value]) -> Result<Self> {
        let log = Self {
            home: tempfile::tempdir()?,
            app,
        };
        fs::create_dir_all(log.path().parent().unwrap())?;
        log.write(records)?;
        Ok(log)
    }

    fn path(&self) -> std::path::PathBuf {
        self.home.path().join(match self.app {
            App::Claude => format!(".claude/projects/-work/{CLAUDE}.jsonl"),
            App::Codex => format!(".codex/sessions/rollout-2026-12-01T10-00-00-{CODEX}.jsonl"),
            App::OpenCode => ".local/share/opencode/opencode.db".to_owned(),
            App::T3 => ".t3/userdata/statev2.sqlite".to_owned(),
        })
    }

    fn write_rows(&self, rows: &[Value]) -> Result<()> {
        let _ = fs::remove_file(self.path());
        let db = Connection::open(self.path())?;
        db.execute_batch("PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; BEGIN;")?;
        if self.app == App::T3 {
            db.execute_batch(T3_TABLES)?;
        } else {
            db.execute_batch(OPENCODE_TABLES)?;
        }
        for (n, row) in rows.iter().enumerate() {
            let (kind, data) = (row["kind"].as_str(), row["data"].to_string());
            let status = row["status"].as_str().unwrap_or("completed");
            let (n, date) = (n as i64 + 1, format!("2026-12-01T10:00:{n:02}.000Z"));
            match row["table"].as_str().unwrap() {
                "t3 message" => db.execute(
                    "INSERT INTO orchestration_v2_projection_messages
                     VALUES (?1, 't1', ?2, ?3, ?3, ?4, NULL)",
                    (n, kind, date, data),
                )?,
                "t3 item" => db.execute(
                    "INSERT INTO orchestration_v2_projection_turn_items
                     VALUES (?1, 't1', NULL, ?1, ?2, ?5, ?3, ?4, NULL)",
                    (n, kind, date, data, status),
                )?,
                "message" => db.execute(
                    "INSERT INTO session_message VALUES ('m' || ?1, 't1', ?2, ?1, ?1, ?1, ?3)",
                    (n, kind, data),
                )?,
                "part" => db.execute(
                    "INSERT INTO session_part VALUES ('m' || (?1 - 1), 't1', 0, ?2, ?1, ?1, ?3)",
                    (n, kind, data),
                )?,
                other => panic!("{other}"),
            };
        }
        db.execute_batch("COMMIT")?;
        Ok(())
    }

    fn write(&self, records: &[Value]) -> Result<()> {
        if !self.app.is_log() {
            return self.write_rows(records);
        }
        let mut text = String::new();
        if self.app == App::Codex {
            let meta = json!({ "type": "session_meta", "timestamp": "2026-12-01T10:00:00Z",
                "payload": { "id": CODEX, "cwd": "/work/My Notes", "thread_source": "user" } });
            text += &format!("{meta}\n");
        }
        for record in records {
            text += &format!("{record}\n");
        }
        Ok(fs::write(self.path(), text)?)
    }

    fn read(&self, from: Option<&str>) -> Result<Reading> {
        let stores = extract::open(self.home.path())?;
        let found = stores[0].list()?;
        assert_eq!((stores.len(), found.len()), (1, 1));
        stores[0].read(&found[0], from)
    }
}

fn read(app: App, records: &[Value]) -> Result<Reading> {
    Log::new(app, records)?.read(None)
}

fn is_read(reading: &Reading) -> bool {
    reading.entries.iter().any(|e| e.text.contains(WORDS))
}

fn claude(kind: &str, key: &str, value: Value) -> Value {
    json!({ "type": kind, "uuid": "u1", "parentUuid": null, "isSidechain": false,
            "sessionId": CLAUDE, "cwd": "/work/My Notes", "version": "2.1.354",
            "timestamp": "2026-12-01T10:00:01Z", key: value })
}

fn codex(kind: &str, payload: Value) -> Value {
    json!({ "type": kind, "timestamp": "2026-12-01T10:00:01Z", "payload": payload })
}

fn row(table: &str, kind: &str, data: Value) -> Value {
    json!({ "table": table, "kind": kind, "data": data })
}

fn t3_item(kind: &str, more: Value) -> Value {
    let mut data = json!({ "id": "i1", "threadId": "t1", "type": kind, "title": null,
        "nativeItemRef": null, "status": "completed", "startedAt": "2026-12-01T10:00:01.000Z" });
    for (key, value) in more.as_object().unwrap() {
        data[key] = value.clone();
    }
    row("t3 item", kind, data)
}

fn commented(record: Value) -> Value {
    let mut all = json!({ "version": 1, "contextId": "c1", "label": "src/a.css:3" });
    for (key, value) in record.as_object().unwrap() {
        all[key] = value.clone();
    }
    let link = format!(
        "[src/a.css:3](t3-context://v1/{}/c1)",
        all["kind"].as_str().unwrap()
    );
    row(
        "t3 message",
        "user",
        json!({ "text": link, "createdBy": "user",
        "context": { "version": 1, "records": [all] } }),
    )
}

fn asked(question: &str, answer: &str) -> Value {
    let options = json!([{ "label": "Yes", "description": "Go on" }]);
    t3_item(
        "user_input_request",
        json!({ "requestId": "r1",
            "questions": [{ "id": "q1", "header": "Go", "question": question, "options": options }],
            "questionAnswer": { "requestId": "r1", "answers": { "q1": answer } } }),
    )
}

fn rows() -> Vec<(App, &'static str, Vec<Value>, Value)> {
    let said = |created_by: &str| {
        json!({ "id": "m1", "threadId": "t1", "text": WORDS, "createdBy": created_by,
            "attachments": [], "streaming": false })
    };
    let reply = json!({ "agent": "build", "model": { "id": "ember" }, "content": [],
        "time": { "created": 1, "completed": 2 } });
    let mut whole = reply.clone();
    whole["content"] =
        json!([{ "type": "reasoning", "text": "Hm" }, { "type": "text", "text": WORDS }]);
    let shown = json!({ "type": "tool", "id": "c1", "name": "t3_send_to_user",
        "time": { "created": 1 },
        "state": { "status": "completed", "input": { "message": WORDS }, "content": [] } });
    let text = json!({ "type": "text", "text": WORDS });
    let tool = |name: &str| {
        t3_item(
            "dynamic_tool",
            json!({ "toolName": name, "input": { "message": WORDS } }),
        )
    };
    vec![
        (
            App::T3,
            "typed",
            vec![],
            row("t3 message", "user", said("user")),
        ),
        (
            App::T3,
            "brief",
            vec![],
            row("t3 message", "user", said("agent")),
        ),
        (
            App::T3,
            "reply",
            vec![],
            row("t3 message", "assistant", said("agent")),
        ),
        (
            App::T3,
            "plan",
            vec![],
            t3_item(
                "proposed_plan",
                json!({ "planId": "p1", "markdown": WORDS, "streaming": false }),
            ),
        ),
        (
            App::T3,
            "comment on a diff",
            vec![],
            commented(json!({ "kind": "review-comment", "text": WORDS, "diff": "+a" })),
        ),
        (
            App::T3,
            "comment on a page",
            vec![],
            commented(
                json!({ "kind": "preview-annotation", "comment": WORDS, "styleChanges": [] }),
            ),
        ),
        (
            App::T3,
            "report of a subagent",
            vec![],
            t3_item(
                "subagent",
                json!({ "driver": "antigravity", "childThreadId": null,
                "result": WORDS }),
            ),
        ),
        (App::T3, "question", vec![], asked(WORDS, "Yes")),
        (App::T3, "answer", vec![], asked("Go on?", WORDS)),
        (App::T3, "shown", vec![], tool("mcp__t3-code__send_to_user")),
        (App::T3, "report", vec![], tool("SubagentHandback")),
        (
            App::OpenCode,
            "typed",
            vec![],
            row(
                "message",
                "user",
                json!({ "text": WORDS, "files": [], "time": { "created": 1 } }),
            ),
        ),
        (
            App::OpenCode,
            "reply",
            vec![],
            row("message", "assistant", whole),
        ),
        (
            App::OpenCode,
            "reply in a row of its own",
            vec![row("message", "assistant", reply.clone())],
            row("part", "text", text.clone()),
        ),
        (
            App::OpenCode,
            "shown",
            vec![row("message", "assistant", reply)],
            row("part", "tool", shown),
        ),
    ]
}

fn messages() -> Vec<(App, &'static str, Value)> {
    let text = |kind: &str| json!([{ "type": kind, "text": WORDS }]);
    let reply = json!({ "id": "m1", "role": "assistant", "model": "claude", "content": text("text"),
                        "usage": { "input_tokens": 1, "output_tokens": 1 } });
    let mixed = json!([{ "type": "thinking", "thinking": "Let me think" },
                       { "type": "text", "text": WORDS },
                       { "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "ls" } }]);
    vec![
        (
            App::Claude,
            "typed",
            claude(
                "user",
                "message",
                json!({ "role": "user", "content": WORDS }),
            ),
        ),
        (
            App::Claude,
            "typed, in parts",
            claude(
                "user",
                "message",
                json!({ "role": "user", "content": text("text") }),
            ),
        ),
        (App::Claude, "reply", claude("assistant", "message", reply)),
        (
            App::Claude,
            "reply with a tool call",
            claude(
                "assistant",
                "message",
                json!({ "id": "m1", "role": "assistant", "content": mixed }),
            ),
        ),
        (
            App::Claude,
            "typed while it worked",
            claude(
                "attachment",
                "attachment",
                json!({ "type": "queued_command", "prompt": WORDS, "commandMode": "prompt",
                        "source_uuid": "u0", "origin": { "kind": "human" } }),
            ),
        ),
        (
            App::Codex,
            "typed",
            codex(
                "response_item",
                json!({ "type": "message", "role": "user", "content": text("input_text") }),
            ),
        ),
        (
            App::Codex,
            "reply",
            codex(
                "response_item",
                json!({ "type": "message", "role": "assistant", "content": text("output_text") }),
            ),
        ),
        (
            App::Codex,
            "report of an agent",
            codex(
                "response_item",
                json!({ "type": "agent_message", "content": text("input_text") }),
            ),
        ),
    ]
}

fn changed(record: &Value) -> Vec<(String, Value)> {
    fn places(value: &Value, at: String, found: &mut Vec<(String, Option<String>)>) {
        match value {
            Value::Object(fields) => {
                for (key, value) in fields {
                    found.push((at.clone(), Some(key.clone())));
                    places(value, format!("{at}/{key}"), found);
                }
            }
            Value::Array(all) => {
                for (n, value) in all.iter().enumerate() {
                    places(value, format!("{at}/{n}"), found);
                }
            }
            Value::String(_) => found.push((at, None)),
            _ => {}
        }
    }
    let mut found = vec![];
    places(record, String::new(), &mut found);
    let mut all = vec![];
    for (at, key) in found {
        let mut new = record.clone();
        let place = new.pointer_mut(&at).unwrap();
        if let Some(key) = key {
            let value = place.as_object_mut().unwrap().remove(&key).unwrap();
            place[format!("{key}_v2")] = value;
            all.push((format!("{at}/{key} is renamed"), new));
            continue;
        }
        let text = place.as_str().unwrap().to_owned();
        if ["/type", "/role", "/kind"]
            .iter()
            .any(|end| at.ends_with(end))
        {
            *place = format!("{text}_v2").into();
            all.push((format!("{at} is {text}_v2"), new));
        } else {
            *place = json!({ "value": text });
            all.push((format!("{at} is an object"), new));
        }
    }
    all
}

#[test]
fn no_change_of_the_format_loses_a_message_unnoticed() -> Result<()> {
    let mut lost = vec![];
    let (mut tried, mut noticed) = (0, 0);
    for (app, name, record) in messages() {
        let reading = read(app, std::slice::from_ref(&record))?;
        assert!(is_read(&reading), "{app:?}, {name}");
        assert_eq!(reading.unknown, BTreeSet::new(), "{app:?}, {name}");
        for (first, record) in changed(&record) {
            let twice = changed(&record).into_iter();
            let twice = twice.map(|(second, record)| (format!("{first}, {second}"), record));
            for (what, record) in [(first.clone(), record.clone())].into_iter().chain(twice) {
                let reading = read(app, &[record])?;
                tried += 1;
                noticed += !reading.unknown.is_empty() as usize;
                if !is_read(&reading) && reading.unknown.is_empty() {
                    lost.push(format!("{app:?}, {name}: {what}"));
                }
            }
        }
    }
    println!(
        "{tried} changed formats, {noticed} noticed, {} lost",
        lost.len()
    );
    assert!(tried > 1000 && noticed > 100, "{tried} {noticed}");
    assert!(
        lost.is_empty(),
        "{} of {tried} lost:\n{}",
        lost.len(),
        lost[..lost.len().min(20)].join("\n")
    );
    Ok(())
}

#[test]
fn no_change_of_a_row_loses_a_message_unnoticed() -> Result<()> {
    let is_row = |row: &Value| {
        row["table"].is_string() && row["kind"].is_string() && row["data"].is_object()
    };
    let is_same_table = |row: &Value, old: &Value| is_row(row) && row["table"] == old["table"];
    let try_all = |(app, name, before, planted): (App, &str, Vec<Value>, Value)| {
        let log = Log::new(app, &[])?;
        let read = |row: Value| -> Result<Reading> {
            log.write(&[&before[..], &[row]].concat())?;
            log.read(None)
        };
        let reading = read(planted.clone())?;
        assert!(is_read(&reading), "{app:?}, {name}: {:?}", reading.entries);
        assert_eq!(reading.unknown, BTreeSet::new(), "{app:?}, {name}");
        let mut all = changed(&planted);
        all.retain(|(_, row)| is_same_table(row, &planted));
        for (first, row) in all.clone() {
            let twice = changed(&row).into_iter();
            let twice = twice.filter(|(_, row)| is_same_table(row, &planted));
            all.extend(twice.map(|(second, row)| (format!("{first}, {second}"), row)));
        }
        let (tried, mut noticed, mut lost) = (all.len(), 0, vec![]);
        for (what, row) in all {
            match read(row) {
                Ok(reading) if reading.unknown.is_empty() => {
                    if !is_read(&reading) {
                        lost.push(format!("{app:?}, {name}: {what}"));
                    }
                }
                _ => noticed += 1,
            }
        }
        anyhow::Ok((tried, noticed, lost))
    };
    let mut lost = vec![];
    let (mut tried, mut noticed) = (0, 0);
    let results: Vec<_> = std::thread::scope(|threads| {
        let all = rows().into_iter();
        let all: Vec<_> = all.map(|row| threads.spawn(|| try_all(row))).collect();
        all.into_iter().map(|one| one.join().unwrap()).collect()
    });
    for result in results {
        let (more, seen, gone) = result?;
        (tried, noticed) = (tried + more, noticed + seen);
        lost.extend(gone);
    }
    println!(
        "{tried} changed rows, {noticed} noticed, {} lost",
        lost.len()
    );
    assert!(tried > 1000 && noticed > 100, "{tried} {noticed}");
    assert!(
        lost.is_empty(),
        "{} of {tried} lost:\n{}",
        lost.len(),
        lost[..lost.len().min(40)].join("\n")
    );
    Ok(())
}

#[test]
fn a_new_kind_of_record_is_noticed_by_its_name() -> Result<()> {
    let part =
        |kind: &str| json!([{ "type": "text", "text": "Hi" }, { "type": kind, "body": WORDS }]);
    let odd = "Something a person wrote";
    for (app, record, kind) in [
        (
            App::Claude,
            claude("assistant_v2", "message", json!({ "content": WORDS })),
            "assistant_v2",
        ),
        (
            App::Claude,
            claude("reply", "message", json!({ "content": "Yes" })),
            "reply",
        ),
        (
            App::Claude,
            claude(
                "user",
                "message",
                json!({ "content": [{ "type": "text_v2", "body": "Yes" }] }),
            ),
            "user/text_v2",
        ),
        (
            App::Codex,
            codex(
                "response_item",
                json!({ "type": "message_v2", "role": "user",
                    "content": [{ "type": "input_text", "text": "Approved" }] }),
            ),
            "response_item/message_v2",
        ),
        (
            App::Codex,
            codex(
                "response_item",
                json!({ "type": "message", "role": "user", "content_v2": "Yes" }),
            ),
            "response_item/message",
        ),
        (App::Claude, claude("note", "body", json!("你好")), "note"),
        (
            App::Claude,
            claude("user", "message", json!({ "content": part("voice_note") })),
            "user/voice_note",
        ),
        (
            App::Claude,
            claude(
                "attachment",
                "attachment",
                json!({ "type": "queued_prompt", "prompt": WORDS }),
            ),
            "attachment/queued_prompt",
        ),
        (
            App::Codex,
            codex(
                "response_item",
                json!({ "type": "message_v2", "body": WORDS }),
            ),
            "response_item/message_v2",
        ),
        (
            App::Codex,
            codex("event_msg", json!({ "type": "spoken", "body": WORDS })),
            "event_msg/spoken",
        ),
        (
            App::Codex,
            codex(
                "event_msg",
                json!({ "type": "item_completed", "item": { "type": "Spoken", "body": WORDS } }),
            ),
            "event_msg/item_completed/Spoken",
        ),
        (
            App::Codex,
            codex(
                "realtime_item",
                json!({ "type": "transcript_segment", "role": "user", "text": WORDS }),
            ),
            "realtime_item/transcript_segment",
        ),
        (
            App::Codex,
            codex(
                "inter_agent_communication",
                json!({ "author": "/root", "content": WORDS }),
            ),
            "inter_agent_communication",
        ),
        (
            App::Claude,
            claude(odd, "message", json!({ "content": WORDS })),
            "(no name)",
        ),
        (
            App::Codex,
            codex(odd, json!({ "body": WORDS })),
            "(no name)",
        ),
    ] {
        let reading = read(app, std::slice::from_ref(&record))?;
        assert_eq!(
            reading.unknown,
            BTreeSet::from([kind.to_owned()]),
            "{record}"
        );
    }
    Ok(())
}

#[test]
fn what_the_apps_write_for_themselves_is_not_noticed() -> Result<()> {
    let mut claude_records = vec![];
    // From ENTRY_APPEND_POLICY in Claude Code 2.1.112 and the readers in its SDK 0.3.356.
    for kind in [
        "system",
        "progress",
        "summary",
        "custom-title",
        "ai-title",
        "last-prompt",
        "tag",
        "agent-name",
        "agent-color",
        "agent-setting",
        "mode",
        "permission-mode",
        "worktree-state",
        "pr-link",
        "file-history-snapshot",
        "file-history-delta",
        "attribution-snapshot",
        "queue-operation",
        "content-replacement",
        "speculation-accept",
        "marble-origami-commit",
        "marble-origami-snapshot",
        "bridge-session",
        "relocated",
    ] {
        claude_records.push(json!({ "type": kind, "sessionId": CLAUDE, "content": WORDS }));
    }
    claude_records.push(json!({ "type": "atis-latch", "sessionId": CLAUDE, "atis": "a8f3" }));
    claude_records.push(
        json!({ "type": "not-yet-known", "sessionId": CLAUDE, "cwd": "/work/My Notes",
        "timestamp": "2026-12-01T10:00:01Z", "tools": ["Bash", "Read"], "count": 3 }),
    );
    claude_records.push(claude(
        "attachment",
        "attachment",
        json!({ "type": "a_new_reminder", "content": WORDS }),
    ));
    for part in [
        "thinking",
        "redacted_thinking",
        "tool_result",
        "document",
        "image",
        "compaction",
        "web_search_tool_result",
        "a_new_tool_result",
        "search_result",
        "tool_reference",
    ] {
        claude_records.push(claude(
            "user",
            "message",
            json!({ "content": [{ "type": part, "content": WORDS }] }),
        ));
    }
    let mut codex_records = vec![];
    // From RolloutItem, ResponseItem, EventMsg and TurnItem in Codex 0.179.0.
    for kind in [
        "turn_context",
        "compacted",
        "world_state",
        "dynamic_tools_updated",
        "retained_context",
        "security_risk_score",
        "inter_agent_communication_metadata",
    ] {
        codex_records.push(codex(kind, json!({ "body": WORDS })));
    }
    for kind in [
        "reasoning",
        "function_call_output",
        "custom_tool_call_output",
        "tool_search_output",
        "additional_tools",
        "compaction",
        "compaction_summary",
        "context_compaction",
        "configuration_update",
        "compaction_trigger",
        "ghost_snapshot",
        "web_search_call",
    ] {
        codex_records.push(codex(
            "response_item",
            json!({ "type": kind, "body": WORDS }),
        ));
    }
    for role in ["developer", "system"] {
        codex_records.push(codex(
            "response_item",
            json!({ "type": "message", "role": role,
            "content": [{ "type": "input_text", "text": WORDS }] }),
        ));
    }
    for kind in [
        "user_message",
        "agent_message",
        "agent_reasoning",
        "agent_reasoning_raw_content",
        "thread_goal_updated",
        "thread_settings_applied",
        "turn_aborted",
        "undo_completed",
        "thread_name_updated",
        "task_started",
        "turn_started",
        "task_complete",
        "turn_complete",
        "entered_review_mode",
        "exited_review_mode",
        "patch_apply_end",
        "context_compacted",
        "mcp_tool_call_end",
        "web_search_end",
        "image_generation_end",
        "sub_agent_activity",
        "raw_response_completed",
        "exec_command_end",
        "error",
        "warning",
    ] {
        codex_records.push(codex("event_msg", json!({ "type": kind, "body": WORDS })));
    }
    for kind in [
        "UserMessage",
        "FunctionCallOutput",
        "HookPrompt",
        "AgentMessage",
        "Plan",
        "Reasoning",
        "CommandExecution",
        "DynamicToolCall",
        "CollabAgentToolCall",
        "SubAgentActivity",
        "WebSearch",
        "ImageView",
        "Extension",
        "ImageGeneration",
        "EnteredReviewMode",
        "ExitedReviewMode",
        "FileChange",
        "McpToolCall",
        "ContextCompaction",
    ] {
        codex_records.push(codex(
            "event_msg",
            json!({ "type": "item_completed",
            "item": { "type": kind, "id": "i1", "body": WORDS } }),
        ));
    }
    codex_records.push(codex(
        "realtime_item",
        json!({ "type": "realtime_session_started", "id": "r1" }),
    ));
    codex_records.push(codex(
        "response_item",
        json!({ "type": "agent_message", "content": [
            { "type": "input_text", "text": "Message Type: MESSAGE\nSender: /root\nPayload:\n" },
            { "type": "encrypted_content", "encrypted_content": "gAAAAAB" }] }),
    ));
    codex_records.push(codex(
        "inter_agent_communication",
        json!({ "author": "/root", "recipient": "/root/a",
        "content": "", "encrypted_content": "gAAAAAB", "trigger_turn": true }),
    ));
    for (app, records) in [(App::Claude, claude_records), (App::Codex, codex_records)] {
        for record in records {
            let reading = read(app, std::slice::from_ref(&record))?;
            assert_eq!(reading.unknown, BTreeSet::new(), "{record}");
        }
    }
    Ok(())
}

#[test]
fn a_new_kind_is_also_noticed_in_what_was_added() -> Result<()> {
    for (app, new) in [
        (
            App::Claude,
            claude("assistant_v2", "message", json!({ "content": WORDS })),
        ),
        (App::Codex, codex("message_v2", json!({ "text": WORDS }))),
    ] {
        let known = messages().into_iter().find(|(a, ..)| *a == app).unwrap().2;
        let log = Log::new(app, std::slice::from_ref(&known))?;
        let before = log.read(None)?;
        assert!(before.unknown.is_empty());
        log.write(&[known, new])?;
        let news = log.read(Some(&before.read_up_to))?;
        assert!(!news.whole && news.entries.is_empty() && news.unknown.len() == 1);
        let after = log.read(Some(&news.read_up_to))?;
        assert!(!after.whole && after.unknown.is_empty());
        assert_eq!(log.read(None)?.unknown, news.unknown);
    }
    Ok(())
}

#[test]
fn a_new_kind_of_row_is_noticed_by_its_name() -> Result<()> {
    let said = json!({ "text": "Yes" });
    let part = json!({ "type": "voice_note", "body": "Yes" });
    let reply = row("message", "assistant", json!({ "content": [] }));
    for (app, rows, kind) in [
        (
            App::T3,
            vec![row("t3 message", "human", said.clone())],
            "message/human",
        ),
        (
            App::T3,
            vec![row("t3 message", "user", json!({ "body": "Yes" }))],
            "message/user",
        ),
        (
            App::T3,
            vec![t3_item("spoken", json!({ "body": WORDS }))],
            "spoken",
        ),
        (App::T3, vec![t3_item("spoken", said.clone())], "spoken"),
        (
            App::T3,
            vec![t3_item("Something a person wrote", said.clone())],
            "(no name)",
        ),
        (
            App::OpenCode,
            vec![row("message", "human", said.clone())],
            "human",
        ),
        (
            App::OpenCode,
            vec![row("message", "human", json!({ "body": WORDS }))],
            "human",
        ),
        (
            App::OpenCode,
            vec![
                row("message", "spoken", json!({})),
                row("part", "text", said.clone()),
            ],
            "spoken",
        ),
        (
            App::OpenCode,
            vec![row("message", "assistant", json!({ "content": [part] }))],
            "assistant/voice_note",
        ),
        (
            App::OpenCode,
            vec![reply, row("part", "voice_note", part)],
            "assistant/voice_note",
        ),
    ] {
        let reading = read(app, &rows)?;
        let expected = BTreeSet::from([kind.to_owned()]);
        assert_eq!(reading.unknown, expected, "{rows:?}");
    }
    Ok(())
}

#[test]
fn a_newer_place_for_the_chats_is_noticed() -> Result<()> {
    let typed = |app| rows().into_iter().find(|(a, ..)| *a == app).unwrap().3;
    for (app, table, newer) in [
        (App::OpenCode, "session_v3", true),
        (App::OpenCode, "session_message_v2", true),
        (App::OpenCode, "session_part_v2", true),
        (App::OpenCode, "session_inbox", false),
        (App::OpenCode, "blob_v2", false),
        (App::OpenCode, "session_view", false),
        (App::T3, "orchestration_v3_projection_messages", true),
        (App::T3, "orchestration_v2_projection_plans", false),
        (App::T3, "projection_threads", false),
    ] {
        let log = Log::new(app, &[typed(app)])?;
        let db = Connection::open(log.path())?;
        db.execute_batch(&format!("CREATE TABLE {table} (id TEXT)"))?;
        let reading = log.read(None)?;
        assert!(is_read(&reading));
        let expected = newer.then(|| table.to_owned());
        assert_eq!(reading.unknown, expected.into_iter().collect());
    }
    for (file, newer) in [
        ("statev3.sqlite", true),
        ("statev3.sqlite-wal", false),
        ("statev1.sqlite", false),
        ("state.sqlite", false),
    ] {
        let log = Log::new(App::T3, &[typed(App::T3)])?;
        fs::write(log.path().with_file_name(file), "")?;
        let expected = newer.then(|| file.to_owned());
        assert_eq!(log.read(None)?.unknown, expected.into_iter().collect());
    }
    Ok(())
}

#[test]
fn a_new_kind_of_row_is_also_noticed_in_what_was_added() -> Result<()> {
    for (app, new) in [
        (App::T3, t3_item("spoken", json!({ "body": WORDS }))),
        (
            App::OpenCode,
            row("message", "human", json!({ "text": "Yes" })),
        ),
        (
            App::OpenCode,
            row("part", "voice_note", json!({ "body": "Yes" })),
        ),
    ] {
        let mut rows = match app {
            App::T3 => vec![row("t3 message", "user", json!({ "text": "Hi" }))],
            _ => vec![row("message", "assistant", json!({ "content": [] }))],
        };
        let log = Log::new(app, &rows)?;
        let first = log.read(None)?;
        assert_eq!(first.unknown, BTreeSet::new());
        rows.push(new);
        log.write(&rows)?;
        let news = log.read(Some(&first.read_up_to))?;
        assert!(!news.whole && news.unknown.len() == 1, "{news:?}");
    }
    Ok(())
}

#[test]
fn rows_that_the_apps_write_for_themselves_are_not_noticed() -> Result<()> {
    let mut t3 = vec![];
    for kind in [
        "notification",
        "reasoning",
        "todo_list",
        "file_change",
        "command_execution",
        "file_search",
        "web_search",
        "approval_request",
        "checkpoint",
        "run_interrupt_request",
        "run_interrupt_result",
        "system_notice",
        "error",
        "compaction",
        "handoff",
        "fork",
        "thread_created",
        "secret_request",
        "link_request",
        "feedback_request",
        "handoff_request",
        "subagent",
    ] {
        t3.push(t3_item(
            kind,
            json!({ "body": WORDS, "text": WORDS, "result": null }),
        ));
    }
    let quoted = json!({ "text": "They wrote [a](t3-context://v1/review-comment/c1)",
        "createdBy": "agent" });
    t3.push(row("t3 message", "user", quoted));
    let question = json!([{ "id": "q1", "question": "Go on?", "options": [] }]);
    for (status, more) in [
        ("cancelled", json!({})),
        ("waiting", json!({})),
        ("completed", json!({ "responseMode": "message" })),
        ("completed", json!({ "questionAnswer": { "answers": {} } })),
    ] {
        let mut item = t3_item("user_input_request", more);
        item["data"]["questions"] = question.clone();
        item["status"] = status.into();
        t3.push(item);
    }
    let tool = |name: &str, input: Value| {
        t3_item("dynamic_tool", json!({ "toolName": name, "input": input }))
    };
    t3.push(tool("mcp__t3-code__send_to_user", json!({})));
    t3.push(tool("Bash", json!({ "command": "ls" })));
    t3.push(t3_item(
        "dynamic_tool",
        json!({ "toolName": null, "input": { "a": WORDS } }),
    ));
    t3.push(t3_item(
        "not_yet_known",
        json!({ "title": WORDS, "count": 3 }),
    ));
    t3.push(row("t3 message", "system", json!({ "text": "" })));

    let mut opencode = vec![row("message", "user", json!({ "text": "" }))];
    for kind in [
        "agent-switched",
        "model-switched",
        "location-switched",
        "synthetic",
        "system",
        "skill",
        "shell",
        "compaction",
        "idle",
    ] {
        opencode.push(row("message", kind, json!({ "text": WORDS })));
    }
    opencode.push(row(
        "message",
        "not-yet-known",
        json!({ "count": 3, "id": "a8f3" }),
    ));
    let streaming = json!({ "type": "tool", "name": "t3_send_to_user",
        "state": { "status": "streaming", "input": "{\"mess" } });
    let reply = json!({ "content": [{ "type": "reasoning", "text": WORDS }, streaming] });
    opencode.push(row("message", "assistant", reply));
    opencode.push(row(
        "part",
        "reasoning",
        json!({ "type": "reasoning", "text": WORDS }),
    ));

    for (app, rows) in [(App::T3, t3), (App::OpenCode, opencode)] {
        for row in &rows {
            if row["table"] == "part" {
                continue;
            }
            let reading = read(app, std::slice::from_ref(row))?;
            assert_eq!(reading.unknown, BTreeSet::new(), "{row}");
        }
        assert_eq!(read(app, &rows)?.unknown, BTreeSet::new());
    }
    Ok(())
}

#[test]
fn a_comment_is_saved_with_the_message_that_it_hangs_on() -> Result<()> {
    let comment = commented(json!({ "kind": "review-comment", "text": WORDS, "diff": "+a" }));
    let reading = read(App::T3, &[comment])?;
    let said: Vec<_> = reading
        .entries
        .iter()
        .map(|e| (e.who, e.text.as_str()))
        .collect();
    let text = format!("[src/a.css:3](t3-context://v1/review-comment/c1)\n\nsrc/a.css:3: {WORDS}");
    assert_eq!(said, [(store::Who::Human, text.as_str())]);
    for (record, kind) in [
        (
            json!({ "kind": "voice-note", "payload": { "body": WORDS } }),
            "message/context/voice-note",
        ),
        (
            json!({ "kind": "review-comment", "body": WORDS }),
            "message/context/review-comment",
        ),
    ] {
        let expected = BTreeSet::from([kind.to_owned()]);
        assert_eq!(read(App::T3, &[commented(record)])?.unknown, expected);
    }
    for record in [
        json!({ "kind": "terminal", "text": WORDS }),
        json!({ "kind": "mention", "path": "My Notes/a.md" }),
        json!({ "kind": "review-comment", "text": "", "diff": "+a" }),
        json!({ "kind": "voice-note", "payload": { "count": 3 } }),
    ] {
        assert_eq!(
            read(App::T3, &[commented(record)])?.unknown,
            BTreeSet::new()
        );
    }
    Ok(())
}

#[test]
fn words_that_moved_within_the_database_are_noticed() -> Result<()> {
    let text = json!({ "type": "text", "text": "Yes" });
    let task = json!({ "type": "tool", "id": "c1", "name": "subagent", "state": { "status": "completed",
        "input": { "prompt": "Go" }, "content": [{ "type": "markdown", "markdown": WORDS }] } });
    let nameless =
        json!({ "type": "tool", "id": "c1", "state": { "status": "completed", "input": {} } });
    let said_in_item = |id: &str| {
        t3_item(
            "assistant_message",
            json!({ "messageId": id, "text": "Yes" }),
        )
    };
    let mut lost_answer = asked("Go on?", "Yes");
    lost_answer["data"]["questionAnswer"] = Value::Null;
    lost_answer["data"]["replies"] = json!({ "q1": "Yes" });
    let mut no_questions = asked("Go on?", "Yes");
    no_questions["data"]["questions"] = json!([]);
    let reply = || row("message", "assistant", json!({ "content": [] }));
    for (app, rows, kind) in [
        (App::T3, vec![said_in_item("gone")], "assistant_message"),
        (
            App::T3,
            vec![
                row("t3 message", "assistant", json!({ "text": "" })),
                said_in_item("1"),
            ],
            "assistant_message",
        ),
        (App::T3, vec![lost_answer], "user_input_request/answers"),
        (App::T3, vec![no_questions], "user_input_request"),
        (
            App::OpenCode,
            vec![
                row("message", "user", json!({ "text": "" })),
                row("part", "text", text),
            ],
            "user/text",
        ),
        (
            App::OpenCode,
            vec![reply(), row("part", "tool", task)],
            "tool/subagent/markdown",
        ),
        (
            App::OpenCode,
            vec![reply(), row("part", "tool", nameless)],
            "tool",
        ),
    ] {
        let unknown = read(app, &rows)?.unknown;
        assert!(unknown.contains(kind), "{kind}: {unknown:?}");
    }
    Ok(())
}

#[test]
fn what_older_versions_lost_holds_nothing() -> Result<()> {
    let question = |answered: Value| {
        let mut item = asked("Go on?", "Yes");
        item["data"]
            .as_object_mut()
            .unwrap()
            .remove("questionAnswer");
        let log = Log::new(App::T3, &[item])?;
        let mut request = json!({ "id": "r1", "kind": "user_input", "status": "resolved",
            "responseCapability": { "type": "live", "providerSessionId": "s1" },
            "nativeRequestRef": { "driver": "claudeAgent", "nativeId": "n1" } });
        for (key, value) in answered.as_object().unwrap() {
            request[key] = value.clone();
        }
        Connection::open(log.path())?.execute(
            "INSERT INTO orchestration_v2_projection_runtime_requests VALUES ('r1', ?1)",
            [request.to_string()],
        )?;
        log.read(None)
    };
    assert_eq!(question(json!({}))?.unknown, BTreeSet::new());
    let answered = question(json!({ "answers": { "q1": WORDS } }))?;
    assert!(is_read(&answered) && answered.unknown.is_empty());
    assert_eq!(
        question(json!({ "replies": { "q1": "Yes" } }))?
            .unknown
            .len(),
        1
    );

    for input in [Value::Null, json!("")] {
        let shown = json!({ "toolName": "t3-code.send_to_user", "input": input });
        let reading = read(App::T3, &[t3_item("dynamic_tool", shown)])?;
        assert_eq!(reading.unknown, BTreeSet::new());
    }
    Ok(())
}

#[test]
fn a_shared_ending_does_not_prove_an_append() -> Result<()> {
    for app in [App::Claude, App::Codex] {
        let typed = messages().into_iter().find(|(a, ..)| *a == app).unwrap().2;
        let message = |text: &str| -> Value {
            serde_json::from_str(&typed.to_string().replace(WORDS, text)).unwrap()
        };
        let common = message(&"x".repeat(8192));
        let log = Log::new(app, &[message("blue"), common.clone()])?;
        let before = log.read(None)?;
        let changed = [message("pink"), common, message("green")];
        let other = Log::new(app, &changed)?;
        log.write(&changed)?;
        for file in [&log, &other] {
            let news = file.read(Some(&before.read_up_to))?;
            assert!(news.whole, "{app:?} skipped a rewritten message");
            assert_eq!(news.entries[0].text, "pink");
            assert_eq!(news.entries.last().unwrap().text, "green");
        }
    }
    Ok(())
}
