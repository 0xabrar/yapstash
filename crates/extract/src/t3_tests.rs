use super::*;
use serde_json::json;
use std::{fs, path::PathBuf};

const MAIN: &str = "aaaa";
const DELEGATE: &str = "thread:delegated-task:d1";
const SUBAGENT: &str = "thread:subagent:s1";

struct Home {
    dir: tempfile::TempDir,
    db: Connection,
}

impl Home {
    fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join(".t3/userdata");
        fs::create_dir_all(&folder)?;
        let db = Connection::open(folder.join("statev2.sqlite"))?;
        db.execute_batch(
            "CREATE TABLE projection_projects (project_id TEXT PRIMARY KEY, title TEXT NOT NULL);
             INSERT INTO projection_projects VALUES ('p1', 'Maps');
             CREATE TABLE orchestration_command_receipts (command_id TEXT PRIMARY KEY, aggregate_kind TEXT,
                aggregate_id TEXT, command_type TEXT, accepted_at TEXT, status TEXT);
             CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY,
                project_id TEXT, title TEXT, archived_at TEXT, deleted_at TEXT, payload_json TEXT);
             CREATE TABLE orchestration_v2_projection_run_attempts (
                attempt_id TEXT PRIMARY KEY, thread_id TEXT, provider TEXT, payload_json TEXT);
             CREATE TABLE orchestration_v2_projection_provider_threads (
                provider_thread_id TEXT PRIMARY KEY, thread_id TEXT, payload_json TEXT, driver TEXT);
             CREATE TABLE orchestration_v2_projection_runs (run_id TEXT PRIMARY KEY, thread_id TEXT,
                status TEXT, payload_json TEXT);
             CREATE TABLE orchestration_v2_projection_messages (message_id TEXT PRIMARY KEY,
                thread_id TEXT, role TEXT, created_at TEXT, updated_at TEXT, payload_json TEXT, run_id TEXT);
             CREATE TABLE orchestration_v2_projection_turn_items (turn_item_id TEXT PRIMARY KEY,
                thread_id TEXT, provider_thread_id TEXT, ordinal INTEGER, type TEXT, status TEXT,
                updated_at TEXT, payload_json TEXT, run_id TEXT);
             CREATE TABLE orchestration_v2_projection_runtime_requests (
                runtime_request_id TEXT PRIMARY KEY, payload_json TEXT);",
        )?;
        Ok(Self { dir, db })
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join(".t3/userdata/statev2.sqlite")
    }

    fn thread(&self, id: &str, parent: Option<&str>, payload: Value) -> Result<()> {
        let mut data = json!({
            "modelSelection": { "instanceId": "codex", "model": "gpt" },
            "lineage": { "parentThreadId": parent },
        });
        for (key, value) in payload.as_object().into_iter().flatten() {
            data[key] = value.clone();
        }
        self.db.execute(
            "INSERT OR REPLACE INTO orchestration_v2_projection_threads
             VALUES (?1, 'p1', 'Title', ?2, NULL, ?3)",
            (id, data["archivedAt"].as_str(), data.to_string()),
        )?;
        Ok(())
    }

    fn session(&self, thread: &str, driver: &str, native: &str, second: u32) -> Result<()> {
        let data = json!({ "createdAt": date(second),
            "nativeThreadRef": { "driver": driver, "nativeId": native } });
        self.db.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES (?1, ?2, ?3, ?4)",
            (format!("pt-{native}"), thread, data.to_string(), driver),
        )?;
        Ok(())
    }

    fn message(
        &self,
        thread: &str,
        second: u32,
        role: &str,
        text: &str,
        more: Value,
    ) -> Result<()> {
        let id = more["id"]
            .as_str()
            .map_or(format!("m{second}"), str::to_owned);
        let mut data = json!({ "text": text, "createdBy": "user" });
        for (key, value) in more.as_object().into_iter().flatten() {
            data[key] = value.clone();
        }
        self.db.execute(
            "INSERT INTO orchestration_v2_projection_messages VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6)
             ON CONFLICT DO UPDATE SET payload_json = excluded.payload_json",
            (
                &id,
                thread,
                role,
                date(second),
                data.to_string(),
                data["runId"].as_str(),
            ),
        )?;
        self.db.execute(
            "INSERT INTO orchestration_v2_projection_turn_items
             VALUES (?1, ?2, NULL, ?3, ?4 || '_message', 'completed', ?5, ?6, ?7)
             ON CONFLICT DO NOTHING",
            (
                format!("item-{id}"),
                thread,
                second,
                role,
                date(second),
                json!({ "messageId": id, "inputIntent": data["inputIntent"] }).to_string(),
                data["runId"].as_str(),
            ),
        )?;
        Ok(())
    }

    fn item(
        &self,
        thread: &str,
        second: u32,
        kind: &str,
        status: &str,
        payload: Value,
    ) -> Result<()> {
        let mut data = json!({ "startedAt": date(second) });
        for (key, value) in payload.as_object().into_iter().flatten() {
            data[key] = value.clone();
        }
        self.db.execute(
            "INSERT INTO orchestration_v2_projection_turn_items
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) ON CONFLICT DO UPDATE SET
             status = excluded.status, payload_json = excluded.payload_json",
            (
                format!("item-{second}"),
                thread,
                data["providerThreadId"].as_str(),
                second,
                kind,
                status,
                date(second),
                data.to_string(),
                data["runId"].as_str(),
            ),
        )?;
        Ok(())
    }

    fn run(&self, id: &str, status: &str, started: Option<u32>) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO orchestration_v2_projection_runs VALUES (?1, ?2, ?3, ?4)",
            (
                id,
                MAIN,
                status,
                json!({ "startedAt": started.map(date) }).to_string(),
            ),
        )?;
        Ok(())
    }

    fn read(&self, thread: &str, read_up_to: Option<&str>) -> Result<Reading> {
        let t3 = open(self.dir.path())?.context("no T3")?;
        let found = t3.list()?.into_iter().find(|f| f.location == thread);
        t3.read(&found.context("no such thread")?, read_up_to)
    }
}

fn date(second: u32) -> String {
    format!("2026-12-18T10:{:02}:{:02}.000Z", second / 60, second % 60)
}

fn short(reading: &Reading) -> Vec<(Who, EntryKind, &str, &str)> {
    let entries = reading.entries.iter();
    entries
        .map(|e| {
            let position = e.reference.rsplit_once('.').unwrap().1;
            (e.who, e.kind, position, e.text.as_str())
        })
        .collect()
}

#[test]
fn a_thread_deleted_after_listing_is_gone_when_read() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    let t3 = open(home.dir.path())?.context("no T3")?;
    let found = t3.list()?.pop().context("no such thread")?;

    home.db.execute(
        "UPDATE orchestration_v2_projection_threads SET deleted_at = ?1 WHERE thread_id = ?2",
        (date(1), MAIN),
    )?;
    let error = t3.read(&found, None).unwrap_err();
    assert_eq!(error.root_cause().to_string(), "the thread is gone");
    Ok(())
}

#[test]
fn a_message_that_grows_replaces_its_short_version() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.message(MAIN, 1, "user", "Where?", json!({}))?;
    home.message(MAIN, 2, "assistant", "Th", json!({}))?;
    let first = home.read(MAIN, None)?;
    assert!(first.whole);
    assert_eq!(first.entries[1].text, "Th");
    assert_eq!(first.entries[1].reference, "t3:aaaa.N2");
    assert_eq!(first.entries[0].time, millis(&date(1))?);

    home.message(MAIN, 2, "assistant", "There", json!({}))?;
    let grown = home.read(MAIN, Some(&first.read_up_to))?;
    assert!(grown.whole);
    let said = (Who::Agent, EntryKind::Message);
    assert_eq!(short(&grown)[1], (said.0, said.1, "N2", "There"));
    assert_eq!(grown.entries.len(), 2);

    home.message(MAIN, 3, "user", "Thanks", json!({}))?;
    let third = home.read(MAIN, Some(&grown.read_up_to))?;
    assert!(!third.whole);
    assert_eq!(
        short(&third),
        [(Who::Human, EntryKind::Message, "N3", "Thanks")]
    );
    let fourth = home.read(MAIN, Some(&third.read_up_to))?;
    assert!(!fourth.whole && fourth.entries.is_empty());
    assert_eq!(fourth.read_up_to, third.read_up_to);

    home.db.execute(
        "DELETE FROM orchestration_v2_projection_messages WHERE message_id = 'm2'",
        [],
    )?;
    let fifth = home.read(MAIN, Some(&third.read_up_to))?;
    assert!(fifth.whole);
    assert_eq!(fifth.entries.len(), 2);
    let older = fifth
        .read_up_to
        .replace(&format!("\"version\":{VERSION}"), "\"version\":0");
    assert!(home.read(MAIN, Some(&older))?.whole);
    Ok(())
}

#[test]
fn a_tool_call_leaves_only_its_time() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.message(MAIN, 2, "user", "Go", json!({}))?;
    let make = json!({ "input": "make" });
    home.item(MAIN, 3, "command_execution", "running", make.clone())?;
    let first = home.read(MAIN, None)?;
    home.item(MAIN, 3, "command_execution", "failed", make)?;
    let look = json!({ "toolName": "look", "input": { "path": "/a" } });
    home.item(MAIN, 1, "dynamic_tool", "completed", look)?;
    let approval = json!({ "requestKind": "command" });
    home.item(MAIN, 4, "approval_request", "completed", approval)?;
    let second = home.read(MAIN, Some(&first.read_up_to))?;
    for (reading, seconds) in [(&first, [3, 3]), (&second, [1, 4])] {
        assert_eq!(
            short(reading),
            [(Who::Human, EntryKind::Message, "N2", "Go")]
        );
        let times = [millis(&date(seconds[0]))?, millis(&date(seconds[1]))?];
        assert_eq!(reading.active, times.into_iter().collect());
        assert!(reading.unknown.is_empty(), "{:?}", reading.unknown);
    }
    Ok(())
}

#[test]
fn what_an_agent_tells_another_stays_with_the_one_it_went_to() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    let said = json!({ "threadId": "pears", "message": "Only the ripe ones" });
    for (n, tool) in [(1, "mcp__t3-code__t3_thread_send"), (2, "SendMessage")] {
        let data = json!({ "toolName": tool, "input": said });
        home.item(MAIN, n, "dynamic_tool", "completed", data)?;
    }
    let read = home.read(MAIN, None)?;
    assert!(read.entries.is_empty(), "{:?}", read.entries);
    assert!(!read.active.is_empty());
    assert!(read.unknown.is_empty(), "{:?}", read.unknown);
    Ok(())
}

#[test]
fn an_agents_report_goes_where_its_log_says() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.thread(DELEGATE, Some(MAIN), json!({}))?;
    home.session(DELEGATE, "claudeAgent", "log", 1)?;
    let report = json!({ "toolName": "StructuredOutput", "input": { "pears": 3 } });
    home.item(DELEGATE, 1, "dynamic_tool", "completed", report.clone())?;
    let mut linked = report;
    linked["providerThreadId"] = "pt-log".into();
    linked["nativeItemRef"] = json!({ "nativeId": "call" });
    home.item(DELEGATE, 2, "dynamic_tool", "completed", linked)?;
    let read = home.read(DELEGATE, None)?;
    let said: Vec<_> = read
        .entries
        .iter()
        .map(|e| (&e.text[..], e.to.as_deref(), e.native_id.as_deref()))
        .collect();
    let text = "{\n  \"pears\": 3\n}";
    let call = r#"["claude:log","call",true,"message"]"#;
    assert_eq!(
        said,
        [(text, Some("t3:aaaa"), None), (text, None, Some(call))]
    );
    Ok(())
}

#[test]
fn a_plan_is_kept_whether_or_not_it_was_approved() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    for (n, status) in [(1, "completed"), (2, "failed"), (3, "running")] {
        let plan = json!({ "plan": format!("Pick row {n}") });
        let data = json!({ "toolName": "ExitPlanMode", "input": plan });
        home.item(MAIN, n, "dynamic_tool", status, data)?;
    }
    let (agent, plan) = (Who::Agent, EntryKind::Plan);
    assert_eq!(
        short(&home.read(MAIN, None)?),
        [
            (agent, plan, "P1", "Pick row 1"),
            (agent, plan, "P2", "Pick row 2"),
            (agent, plan, "P3", "Pick row 3"),
        ]
    );
    Ok(())
}

#[test]
fn what_an_entry_needs_from_another_table_may_come_later() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.message(MAIN, 1, "user", "Go", json!({}))?;
    home.db.execute(
        "DELETE FROM orchestration_v2_projection_turn_items WHERE turn_item_id = 'item-m1'",
        [],
    )?;
    let questions = json!([{ "id": "0", "question": "Which?" }]);
    let asked = json!({ "questions": questions, "requestId": "r1", "responseMode": "dialog" });
    home.item(MAIN, 2, "user_input_request", "completed", asked)?;
    let first = home.read(MAIN, None)?;
    assert!(short(&first)[0].2.starts_with('M'));
    assert_eq!(first.entries.len(), 2);

    home.message(MAIN, 1, "user", "Go", json!({}))?;
    let second = home.read(MAIN, Some(&first.read_up_to))?;
    assert!(second.whole);
    assert_eq!(short(&second)[0].2, "N1");

    home.db.execute(
        "INSERT INTO orchestration_v2_projection_runtime_requests VALUES ('r1', ?1)",
        [json!({ "answers": { "0": "A" } }).to_string()],
    )?;
    let third = home.read(MAIN, Some(&second.read_up_to))?;
    assert!(third.whole);
    assert_eq!(short(&third)[2].3, "Which?\nA");
    Ok(())
}

#[test]
fn a_second_original_shows_up_without_new_text() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.session(MAIN, "codex", "c1", 1)?;
    home.message(MAIN, 1, "user", "Go", json!({}))?;
    let first = home.read(MAIN, None)?;
    assert_eq!(first.about.same_chat, [SourceId::new(App::Codex, "c1")]);
    assert_eq!(first.about.model.as_deref(), Some("gpt"));
    assert_eq!(first.about.project.as_deref(), Some("Maps"));

    home.session(MAIN, "opencode", "ses_1", 2)?;
    home.session(MAIN, "antigravity", "x", 3)?;
    let model = json!({ "modelSelection": { "instanceId": "opencode", "model": "ember" } });
    home.thread(MAIN, None, model)?;
    let second = home.read(MAIN, Some(&first.read_up_to))?;
    assert!(!second.whole && second.entries.is_empty());
    assert_eq!(second.read_up_to, first.read_up_to);
    assert_eq!(
        second.about.same_chat,
        [
            SourceId::new(App::Codex, "c1"),
            SourceId::new(App::OpenCode, "ses_1")
        ]
    );
    assert_eq!(second.about.provider.as_deref(), Some("opencode"));
    Ok(())
}

#[test]
fn says_when_a_thread_was_settled_or_archived() -> Result<()> {
    let home = Home::new()?;
    let finished = |payload: Value| -> Result<_> {
        home.thread(MAIN, None, payload)?;
        Ok(home.read(MAIN, None)?.about.finished)
    };
    let (settled, archived) = (millis(&date(5))?, millis(&date(9))?);
    assert_eq!(finished(json!({}))?, None);
    assert_eq!(finished(json!({ "settledAt": date(5) }))?, None);
    let done = json!({ "settledOverride": "settled", "settledAt": date(5) });
    let how = FinishedHow::Settled;
    assert_eq!(finished(done.clone())?, Some(Finished { at: settled, how }));
    home.db.execute(
        "INSERT INTO orchestration_command_receipts
         VALUES ('c', 'thread', ?1, 'thread.auto-settle', ?2, 'accepted')",
        [MAIN, &date(7)],
    )?;
    let at = millis(&date(7))?;
    assert_eq!(finished(done.clone())?, Some(Finished { at, how }));
    let mut imported = done.clone();
    imported["historyOrigin"] = "v1_import".into();
    assert_eq!(finished(imported)?, None);
    let mut both = done;
    both["archivedAt"] = date(9).into();
    let how = FinishedHow::Archived;
    assert_eq!(finished(both)?, Some(Finished { at: archived, how }));
    Ok(())
}

#[test]
fn agents_and_people_are_told_apart() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.thread(DELEGATE, Some(MAIN), json!({}))?;
    home.message(
        DELEGATE,
        1,
        "user",
        "Count",
        json!({ "createdBy": "agent" }),
    )?;
    home.message(
        DELEGATE,
        2,
        "assistant",
        "Three",
        json!({ "createdBy": "agent" }),
    )?;
    home.message(DELEGATE, 3, "user", "Sure?", json!({}))?;
    let instructions = "# AGENTS.md instructions for /work";
    home.message(DELEGATE, 4, "user", instructions, json!({}))?;
    let child = home.read(DELEGATE, None)?;
    assert_eq!(child.about.kind, ChatKind::Delegate);
    assert_eq!(child.about.started_by, Some(SourceId::new(App::T3, MAIN)));
    let message = EntryKind::Message;
    assert_eq!(
        short(&child),
        [
            (Who::AgentBrief, message, "N1", "Count"),
            (Who::Agent, message, "N2", "Three"),
            (Who::Human, message, "N3", "Sure?")
        ]
    );
    assert_eq!(
        child.entries[0].to.as_deref(),
        Some("t3:thread:delegated-task:d1")
    );
    assert_eq!(child.entries[2].to, None);

    let delegate = json!({ "title": "Counting", "driver": "codex", "childThreadId": DELEGATE,
                           "result": "Three", "completedAt": date(14), "prompt": "Count" });
    home.item(MAIN, 11, "subagent", "completed", delegate)?;
    let done = json!({ "createdBy": "agent", "delegatedCompletion": { "taskIds": ["d1"] } });
    home.message(
        MAIN,
        15,
        "user",
        "Delegated task d1 [completed]:\nThree",
        done,
    )?;
    let notice = json!({ "createdBy": "agent", "notification": { "summary": "Command finished" } });
    home.message(MAIN, 16, "user", "<background-result>\nmuch output", notice)?;
    let parent = home.read(MAIN, None)?;
    assert_eq!(short(&parent)[..1], [(Who::Agent, message, "R11", "Three")]);
    assert_eq!(parent.entries[0].to.as_deref(), Some("t3:aaaa"));
    assert_eq!(parent.entries[0].time, millis(&date(14))?);
    assert_eq!(parent.entries.len(), 2);
    assert_eq!(parent.entries[1].who, Who::Injected);
    assert_eq!(parent.entries[1].text, "Command finished");
    Ok(())
}

#[test]
fn remote_delegate_brief_is_saved_with_its_parent() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    let mut launch = json!({"origin":"app_owned","childThreadId":null,
        "remoteChild":{"environmentId":"elsewhere","threadId":"away"},
        "prompt":"Count", "result":"Three", "completedAt":date(3), "runId":"launch"});
    home.item(MAIN, 1, "subagent", "completed", launch.clone())?;
    let read = home.read(MAIN, None)?;
    assert!(read.unknown.is_empty());
    assert_eq!(
        short(&read),
        [
            (Who::AgentBrief, EntryKind::Message, "B1", "Count"),
            (Who::Agent, EntryKind::Message, "R1", "Three"),
        ]
    );
    home.run("launch", "rolled_back", Some(1))?;
    assert!(home.read(MAIN, None)?.entries.is_empty());
    home.run("launch", "completed", Some(1))?;
    launch["remoteChild"]["threadId"] = Value::Null;
    home.item(MAIN, 1, "subagent", "completed", launch)?;
    assert!(home.read(MAIN, None)?.unknown.contains("subagent"));
    Ok(())
}

#[test]
fn a_launch_that_its_thread_does_not_have_is_reported() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.thread(DELEGATE, Some(MAIN), json!({}))?;
    for child in [Value::Null, DELEGATE.into()] {
        let launch = json!({ "childThreadId": child, "prompt": "Count", "result": null });
        home.item(MAIN, 1, "subagent", "running", launch)?;
        let reported = home.read(MAIN, None)?.unknown;
        assert!(!reported.is_empty(), "{child}");
    }
    let brief = json!({ "createdBy": "agent" });
    home.message(DELEGATE, 2, "user", "Count", brief)?;
    assert!(home.read(MAIN, None)?.unknown.is_empty());
    Ok(())
}

#[test]
fn subagent_uses_its_launch_session_and_rejects_ambiguous_attempts() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.session(MAIN, "claudeAgent", "later", 1)?;
    home.thread(SUBAGENT, Some(MAIN), json!({}))?;
    home.item(
        MAIN,
        1,
        "subagent",
        "completed",
        json!({
            "childThreadId": SUBAGENT, "origin": "provider_native", "runId":"launch",
            "providerThreadId":"pt-later", "nativeItemRef":{"nativeId":"a1"}, "result":null
        }),
    )?;
    let lookup = || -> Result<_> {
        Ok(claude_launches(&home.db, MAIN, Some(SUBAGENT))?
            .remove(SUBAGENT)
            .flatten())
    };
    let attempt = |n: &str, run: &str, session: &str| {
        let data = json!({"providerThreadId":"pt-later","runId":run,"nativeThreadId":session});
        home.db.execute(
            "INSERT INTO orchestration_v2_projection_run_attempts VALUES (?1, ?2, 'claudeAgent', ?3)",
            (n, MAIN, data.to_string()),
        )
    };
    attempt("other", "next", "later")?;
    assert_eq!(lookup()?, None);
    attempt("first", "launch", "original")?;
    assert_eq!(
        lookup()?,
        Some(SourceId::new(App::Claude, "agent-a1@original"))
    );
    home.db.execute(
        "UPDATE orchestration_v2_projection_provider_threads SET thread_id = 'copy'",
        [],
    )?;
    assert_eq!(
        lookup()?,
        Some(SourceId::new(App::Claude, "agent-a1@original"))
    );
    assert!(home.read(MAIN, None)?.unknown.is_empty());
    attempt("retry", "launch", "other")?;
    assert!(home.read(MAIN, None)?.unknown.contains("subagent/session"));
    assert_eq!(lookup()?, None);
    Ok(())
}

#[test]
fn finds_the_log_of_a_subagent_that_claude_started() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.session(MAIN, "claudeAgent", "session", 1)?;
    home.thread(SUBAGENT, Some(MAIN), json!({}))?;
    let started = json!({ "childThreadId": SUBAGENT, "origin": "provider_native",
        "providerThreadId": "pt-session", "nativeItemRef": { "nativeId": "a1" },
        "result": "This agent's report was delivered to you as a message from \"x\"." });
    home.item(MAIN, 1, "subagent", "completed", started)?;
    let handed_in = json!({ "toolName": "SubagentHandback", "input": { "message": "Found it" } });
    home.item(SUBAGENT, 2, "dynamic_tool", "completed", handed_in)?;

    let child = home.read(SUBAGENT, None)?;
    assert_eq!(
        child.about.same_chat,
        [SourceId::new(App::Claude, "agent-a1@session")]
    );
    assert_eq!(
        short(&child),
        [(Who::Agent, EntryKind::Message, "R2", "Found it")]
    );
    assert_eq!(child.entries[0].to.as_deref(), Some("t3:aaaa"));
    let parent = home.read(MAIN, None)?;
    assert!(parent.entries.is_empty() && !parent.active.is_empty());
    Ok(())
}

#[test]
fn what_was_said_through_tools_is_kept_in_full() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    let long = "word ".repeat(1000);
    let shown = json!({ "toolName": "mcp__t3-code__send_to_user", "input": { "message": long } });
    home.item(MAIN, 1, "dynamic_tool", "completed", shown)?;
    let questions = json!([{ "id": "0", "question": "Which?", "options": [{ "label": "A" }] }]);
    let mut asked = json!({ "questions": questions, "requestId": "r1", "responseMode": "message" });
    home.item(MAIN, 2, "user_input_request", "completed", asked.clone())?;
    home.message(
        MAIN,
        3,
        "user",
        "Which?\nA",
        json!({ "id": "async-answer:r1" }),
    )?;
    asked["requestId"] = "r2".into();
    asked["responseMode"] = "dialog".into();
    asked["completedAt"] = date(5).into();
    home.db.execute(
        "INSERT INTO orchestration_v2_projection_runtime_requests VALUES ('r2', ?1)",
        [json!({ "answers": { "0": ["A", "B"] } }).to_string()],
    )?;
    home.item(MAIN, 4, "user_input_request", "completed", asked)?;
    let sent =
        json!({ "toolName": "SendUserFile", "input": { "files": ["/a"], "caption": "See" } });
    home.item(MAIN, 5, "dynamic_tool", "completed", sent)?;
    assert_eq!(
        short(&home.read(MAIN, None)?),
        [
            (Who::Agent, EntryKind::Shown, "S1", long.as_str()),
            (Who::Agent, EntryKind::Question, "Q2", "Which?\n- A"),
            (Who::Human, EntryKind::Answer, "N3", "Which?\nA"),
            (Who::Agent, EntryKind::Question, "Q4", "Which?\n- A"),
            (Who::Human, EntryKind::Answer, "A4", "Which?\nA, B"),
            (Who::Agent, EntryKind::Shown, "S5", "See\n/a")
        ]
    );
    Ok(())
}

#[test]
fn what_the_app_shows_is_kept_with_what_it_says() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    let steps = json!([{ "text": "Pick", "status": "done" }, { "text": "Peel" }]);
    for (n, kind, data) in [
        (
            1,
            "system_notice",
            json!({ "title": null, "message": "Some messages are missing" }),
        ),
        (
            2,
            "error",
            json!({ "failure": { "message": "Limit reached" } }),
        ),
        (
            3,
            "run_interrupt_request",
            json!({ "message": "Stopped by you" }),
        ),
        (4, "todo_list", json!({ "steps": steps })),
        (
            5,
            "secret_request",
            json!({ "label": "PIN", "reason": "To pair the phone" }),
        ),
    ] {
        home.item(MAIN, n, kind, "completed", data)?;
    }
    let read = home.read(MAIN, None)?;
    let (shown, question) = (EntryKind::Shown, EntryKind::Question);
    assert_eq!(
        short(&read),
        [
            (Who::Injected, shown, "N1", "Some messages are missing"),
            (Who::Injected, shown, "N2", "Limit reached"),
            (Who::Injected, shown, "N3", "Stopped by you"),
            (Who::Agent, shown, "N4", "Pick\nPeel"),
            (Who::Agent, question, "N5", "PIN\nTo pair the phone"),
        ]
    );
    Ok(())
}

#[test]
fn a_database_that_cannot_be_read_is_an_error_not_an_empty_store() -> Result<()> {
    let nowhere = tempfile::tempdir()?;
    assert!(open(nowhere.path())?.is_none());

    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.db.execute_batch("BEGIN EXCLUSIVE")?;
    let error = open(home.dir.path())?.context("no T3")?.list().unwrap_err();
    assert!(format!("{error:#}").contains("locked"), "{error:#}");
    home.db.execute_batch("COMMIT")?;
    assert_eq!(open(home.dir.path())?.context("no T3")?.list()?.len(), 1);

    let good = fs::read(home.path())?;
    for bad in [&b""[..], b"not a database at all", &good[..good.len() / 2]] {
        fs::write(home.path(), bad)?;
        assert!(open(home.dir.path())?.context("no T3")?.list().is_err());
    }
    Ok(())
}

#[test]
fn native_ids_follow_the_items_provider_and_part() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.session(MAIN, "codex", "first", 1)?;
    home.session(MAIN, "opencode", "second", 2)?;
    home.message(MAIN, 1, "user", "Hello", json!({}))?;
    home.db.execute(
        "UPDATE orchestration_v2_projection_turn_items SET provider_thread_id = 'pt-first',
         payload_json = json_set(payload_json, '$.nativeItemRef.nativeId', 'same')",
        [],
    )?;
    let asked = json!({"providerThreadId":"pt-second", "nativeItemRef":{"nativeId":"same"},
        "questions":[{"question":"Again?", "id":"0"}], "questionAnswer":{"answers":{"0":["yes"]}}});
    home.item(MAIN, 2, "user_input_request", "completed", asked)?;
    home.item(
        MAIN,
        3,
        "dynamic_tool",
        "completed",
        json!({"nativeItemRef":{"nativeId":"same"}}),
    )?;
    let first = home.read(MAIN, None)?;
    let ids: Vec<_> = first
        .entries
        .iter()
        .map(|e| e.native_id.as_deref())
        .collect();
    assert_eq!(
        ids,
        [
            Some(r#"["codex:first","same",false,"message"]"#),
            Some(r#"["opencode:second","same",true,"question"]"#),
            Some(r#"["opencode:second","same",true,"answer"]"#),
        ]
    );
    home.db.execute(
        "UPDATE orchestration_v2_projection_turn_items SET payload_json =
         json_set(payload_json, '$.nativeItemRef.nativeId', 'next') WHERE ordinal = 1",
        [],
    )?;
    let next = home.read(MAIN, Some(&first.read_up_to))?;
    assert!(next.whole);
    assert_ne!(first.entries[0].native_id, next.entries[0].native_id);
    home.db.execute(
        "UPDATE orchestration_v2_projection_provider_threads SET payload_json =
         json_set(payload_json, '$.nativeThreadRef.nativeId', 'other') WHERE provider_thread_id = 'pt-first'", [])?;
    let moved = home.read(MAIN, Some(&next.read_up_to))?;
    assert!(moved.whole);
    assert_ne!(moved.entries[0].native_id, next.entries[0].native_id);
    Ok(())
}

#[test]
fn historical_attempt_uses_the_driver_of_its_own_provider_thread() -> Result<()> {
    for (driver, app) in [
        ("claudeAgent", App::Claude),
        ("codex", App::Codex),
        ("opencode", App::OpenCode),
    ] {
        let home = Home::new()?;
        home.thread(MAIN, None, json!({}))?;
        home.session(MAIN, driver, "now", 1)?;
        home.session("other", "codex", "foreign", 2)?;
        home.message(
            MAIN,
            1,
            "user",
            "Go",
            json!({"nativeItemRef":{"nativeId":"item"}}),
        )?;
        let attempt = json!({"providerThreadId":"pt-foreign","nativeThreadId":"before"});
        home.db.execute(
            "INSERT INTO orchestration_v2_projection_run_attempts VALUES ('a', ?1, 'work', ?2)",
            (MAIN, attempt.to_string()),
        )?;
        let first = home.read(MAIN, None)?;
        assert_eq!(first.about.same_chat, [SourceId::new(app, "now")]);
        assert!(first.entries[0].native_id.is_some());
        home.db.execute(
            "UPDATE orchestration_v2_projection_run_attempts SET payload_json =
            json_set(payload_json, '$.providerThreadId', 'pt-now')",
            [],
        )?;
        let next = home.read(MAIN, Some(&first.read_up_to))?;
        assert_eq!(
            next.about.same_chat,
            [SourceId::new(app, "now"), SourceId::new(app, "before")]
        );
        assert!(next.whole);
        assert_eq!(next.entries[0].native_id, None);
    }
    Ok(())
}

#[test]
fn historical_attempt_keeps_legacy_names_and_uses_a_driver_without_a_current_session() -> Result<()>
{
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.session("other", "codex", "foreign", 1)?;
    home.db.execute(
        "INSERT INTO orchestration_v2_projection_provider_threads VALUES ('pt', ?1, ?2, 'opencode')",
        (
            MAIN,
            json!({"nativeThreadRef":null}).to_string(),
        ),
    )?;
    for (instance, thread, id) in [
        ("claudeAgent", "pt-foreign", "a"),
        ("codex", "missing", "b"),
        ("work", "pt", "c"),
    ] {
        let attempt = json!({"providerThreadId":thread,"nativeThreadId":id});
        home.db.execute(
            "INSERT INTO orchestration_v2_projection_run_attempts VALUES (?1, ?2, ?3, ?4)",
            (id, MAIN, instance, attempt.to_string()),
        )?;
    }
    assert_eq!(
        home.read(MAIN, None)?.about.same_chat,
        [
            SourceId::new(App::Claude, "a"),
            SourceId::new(App::Codex, "b"),
            SourceId::new(App::OpenCode, "c")
        ]
    );
    Ok(())
}

#[test]
fn git_uses_only_the_current_threads_explicit_links() -> Result<()> {
    let home = Home::new()?;
    home.thread(
        MAIN,
        None,
        json!({
            "branch": "fix/maps",
            "pullRequests": [
                {"url": "https://github.com/Acme/Maps/pull/7?token=discard#fragment"},
                {"url": "https://github.com/acme/maps/pull/7/"},
                {"url": "https://github.com/guide_team/maps/pull/12/files?view=1"},
                {"url": "https://github.com/guide_team/maps/pull/12/changes"},
                {"url": "https://github.com/guide_team/maps/pull/13/other"},
                {"url": "https://user:pass@github.com/acme/maps/pull/8"},
                {"url": "https://github.com.evil.test/acme/maps/pull/9"}
            ],
            "linkedPullRequest": {"url":"https://github.com/acme/maps/pull/10"},
            "branchPullRequest": {"url":"https://github.com/acme/maps/pull/11"}
        }),
    )?;
    home.message(MAIN, 1, "user", "Where?", json!({}))?;
    let first = home.read(MAIN, None)?;
    assert_eq!(first.about.git.branch.as_deref(), Some("fix/maps"));
    assert_eq!(
        json!(first.about.git.pull_requests),
        json!([
            "https://github.com/acme/maps/pull/10",
            "https://github.com/acme/maps/pull/11",
            "https://github.com/acme/maps/pull/7",
            "https://github.com/guide_team/maps/pull/12"
        ])
    );
    home.thread(DELEGATE, Some(MAIN), json!({}))?;
    assert_eq!(home.read(DELEGATE, None)?.about.git, store::Git::default());
    home.thread(MAIN, None, json!({"branch":"next"}))?;
    let next = home.read(MAIN, Some(&first.read_up_to))?;
    assert!(next.entries.is_empty());
    assert_eq!(next.about.git.branch.as_deref(), Some("next"));
    assert!(next.about.git.pull_requests.is_empty());
    Ok(())
}

#[test]
fn a_rolled_back_run_keeps_cleanup_evidence_but_hides_text_until_restored() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.session(MAIN, "codex", "c1", 1)?;
    home.run("r1", "completed", Some(1))?;
    home.run("r2", "completed", Some(3))?;
    home.message(MAIN, 1, "user", "Pears?", json!({ "runId": "r1" }))?;
    home.message(MAIN, 2, "assistant", "Three", json!({ "runId": "r1" }))?;
    home.message(MAIN, 3, "user", "Plums?", json!({ "runId": "r2" }))?;
    home.message(MAIN, 4, "assistant", "Nine", json!({ "runId": "r2" }))?;
    let plan = json!({ "runId": "r2", "toolName": "ExitPlanMode", "input": { "plan": "Pick" } });
    home.item(MAIN, 5, "dynamic_tool", "completed", plan)?;
    let ran = json!({ "runId": "r2", "input": "ls", "nativeItemRef": { "nativeId": "call" } });
    home.item(MAIN, 6, "command_execution", "completed", ran)?;
    let new = json!({ "runId": "r2", "body": "Nobody reads this" });
    home.item(MAIN, 7, "spoken", "completed", new)?;
    let lost = json!({ "runId": "r2", "messageId": "gone", "text": "Lost words" });
    home.item(MAIN, 8, "assistant_message", "completed", lost)?;

    let texts = |r: &Reading| r.entries.iter().map(|e| e.text.clone()).collect::<Vec<_>>();
    let all = home.read(MAIN, None)?;
    assert_eq!(texts(&all), ["Pears?", "Three", "Plums?", "Nine", "Pick"]);
    assert_eq!(all.unknown.len(), 2, "{:?}", all.unknown);

    home.run("r2", "rolled_back", Some(3))?;
    let undone = home.read(MAIN, Some(&all.read_up_to))?;
    assert!(undone.whole);
    assert_eq!(texts(&undone), ["Pears?", "Three"]);
    assert!(undone.unknown.is_empty(), "{:?}", undone.unknown);
    assert_eq!(undone.active.times().max(), Some(millis(&date(7))?));
    let call = (SourceId::new(App::Codex, "c1"), "call".to_owned());
    assert_eq!(undone.ran, [call]);
    let same = home.read(MAIN, Some(&undone.read_up_to))?;
    assert!(!same.whole && same.entries.is_empty());

    home.run("r2", "completed", Some(3))?;
    let redone = home.read(MAIN, Some(&undone.read_up_to))?;
    assert!(redone.whole);
    assert_eq!(texts(&redone), texts(&all));
    assert_eq!(redone.unknown, all.unknown);
    assert_eq!(redone.read_up_to, all.read_up_to);
    Ok(())
}

#[test]
fn a_queued_message_is_hidden_until_its_run_starts() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.message(MAIN, 1, "user", "Pears?", json!({}))?;
    let queued = json!({ "runId": "r1", "inputIntent": "queued_turn" });
    home.message(MAIN, 2, "user", "Plums?", queued)?;
    let steer = json!({ "runId": "r1", "inputIntent": "promoted_queued_to_steer" });
    home.message(MAIN, 3, "user", "Hurry", steer)?;
    home.message(MAIN, 4, "assistant", "Nine", json!({ "runId": "r1" }))?;
    let mut last: Option<String> = None;
    for (status, started, shown) in [
        ("queued", None, false),
        ("running", Some(2), true),
        ("cancelled", None, false),
        ("cancelled", Some(2), true),
        ("queued", None, false),
        ("interrupted", None, true),
    ] {
        home.run("r1", status, started)?;
        let now = home.read(MAIN, last.as_deref())?;
        assert!(now.whole, "{status}");
        let texts: Vec<_> = now.entries.iter().map(|e| e.text.as_str()).collect();
        let expected: &[&str] = match shown {
            true => &["Pears?", "Plums?", "Hurry", "Nine"],
            false => &["Pears?", "Hurry", "Nine"],
        };
        assert_eq!(texts, expected, "{status} {started:?}");
        last = Some(now.read_up_to);
    }
    Ok(())
}

#[test]
fn a_new_message_that_is_hidden_still_counts_as_use() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.message(MAIN, 1, "user", "Pears?", json!({}))?;
    let first = home.read(MAIN, None)?;
    home.run("r1", "queued", None)?;
    let queued = json!({ "runId": "r1", "inputIntent": "queued_turn" });
    home.message(MAIN, 2, "user", "Plums?", queued)?;
    let next = home.read(MAIN, Some(&first.read_up_to))?;
    assert!(next.entries.is_empty());
    assert_eq!(next.active, [millis(&date(2))?].into_iter().collect());
    Ok(())
}

#[test]
fn what_an_interrupted_run_already_said_stays() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    for (n, status) in [(1, "interrupted"), (3, "failed"), (5, "cancelled")] {
        let run = format!("r{n}");
        home.run(&run, status, Some(n))?;
        home.message(MAIN, n, "user", "Count", json!({ "runId": run }))?;
        home.message(MAIN, n + 1, "assistant", "One, tw", json!({ "runId": run }))?;
        home.db.execute(
            "INSERT INTO orchestration_v2_projection_run_attempts VALUES (?1, ?2, 'codex', ?3)",
            (
                &run,
                MAIN,
                json!({ "runId": run, "status": "superseded" }).to_string(),
            ),
        )?;
    }
    let read = home.read(MAIN, None)?;
    let texts: Vec<_> = read.entries.iter().map(|e| e.text.as_str()).collect();
    assert_eq!(texts, ["Count", "One, tw"].repeat(3));
    Ok(())
}

#[test]
fn a_message_follows_its_items_and_then_its_own_run() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.run("gone", "rolled_back", Some(1))?;
    home.run("kept", "completed", Some(1))?;
    home.message(MAIN, 1, "user", "Pears?", json!({ "runId": "gone" }))?;
    let shown = || Ok::<_, anyhow::Error>(home.read(MAIN, None)?.entries.len());
    assert_eq!(shown()?, 0);
    let again = json!({ "messageId": "m1", "runId": "kept" });
    home.item(MAIN, 2, "user_message", "completed", again)?;
    assert_eq!(shown()?, 1);
    assert!(home.read(MAIN, None)?.entries[0].reference.ends_with(".N2"));
    home.db.execute(
        "DELETE FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1",
        [MAIN],
    )?;
    assert_eq!(shown()?, 0);
    home.run("gone", "completed", Some(1))?;
    assert_eq!(shown()?, 1);
    Ok(())
}

#[test]
fn a_launch_whose_brief_is_hidden_is_reported() -> Result<()> {
    let home = Home::new()?;
    home.thread(MAIN, None, json!({}))?;
    home.thread(DELEGATE, Some(MAIN), json!({}))?;
    let brief = json!({ "createdBy": "agent", "runId": "child" });
    home.message(DELEGATE, 2, "user", "Count", brief)?;
    let launch = json!({ "childThreadId": DELEGATE, "prompt": "Count", "result": null,
        "runId": "parent" });
    home.item(MAIN, 1, "subagent", "completed", launch)?;
    assert!(home.read(MAIN, None)?.unknown.is_empty());
    home.db.execute(
        "INSERT INTO orchestration_v2_projection_runs VALUES ('child', ?1, 'rolled_back', '{}')",
        [DELEGATE],
    )?;
    assert!(home.read(MAIN, None)?.unknown.contains("subagent"));
    home.run("parent", "rolled_back", Some(1))?;
    assert!(home.read(MAIN, None)?.unknown.is_empty());
    Ok(())
}
