use super::*;
use serde_json::json;
use std::fs;

struct Home {
    dir: tempfile::TempDir,
    db: Connection,
}

impl Home {
    fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join(".local/share/opencode");
        fs::create_dir_all(&folder)?;
        let db = Connection::open(folder.join("opencode.db"))?;
        db.execute_batch(
            "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, title TEXT,
                directory TEXT, model TEXT, time_archived INTEGER,
                tokens_input INTEGER DEFAULT 0, tokens_output INTEGER DEFAULT 0,
                tokens_reasoning INTEGER DEFAULT 0, tokens_cache_read INTEGER DEFAULT 0,
                tokens_cache_write INTEGER DEFAULT 0);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
                seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);
             CREATE TABLE session_part (message_id TEXT, session_id TEXT, ordinal INTEGER,
                type TEXT, time_created INTEGER, time_updated INTEGER, data TEXT,
                PRIMARY KEY (message_id, ordinal));",
        )?;
        Ok(Self { dir, db })
    }

    fn session(&self, id: &str, parent: Option<&str>) -> Result<()> {
        let model = r#"{"id":"ember","providerID":"go","variant":"high"}"#;
        self.db.execute(
            "INSERT INTO session_v2 VALUES (?1, ?2, 'Title', '/work', ?3, NULL, 10, 4, 3, 500, 7)",
            (id, parent, model),
        )?;
        Ok(())
    }

    fn message(&self, session: &str, n: i64, kind: &str, data: Value) -> Result<()> {
        self.db.execute(
            "INSERT INTO session_message VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)",
            (
                format!("msg_{n}"),
                session,
                kind,
                n,
                n * 1000,
                data.to_string(),
            ),
        )?;
        Ok(())
    }

    fn part(&self, session: &str, n: i64, ordinal: i64, data: Value) -> Result<()> {
        self.db.execute(
            "INSERT INTO session_part VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)
             ON CONFLICT DO UPDATE SET data = excluded.data",
            (
                format!("msg_{n}"),
                session,
                ordinal,
                data["type"].as_str(),
                n * 1000 + ordinal,
                data.to_string(),
            ),
        )?;
        Ok(())
    }

    fn read(&self, session: &str, read_up_to: Option<&str>) -> Result<Reading> {
        let opencode = open(self.dir.path())?.context("no OpenCode")?;
        let found = opencode.list()?.into_iter().find(|f| f.location == session);
        opencode.read(&found.context("no such session")?, read_up_to)
    }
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
fn a_message_that_grows_replaces_its_short_version() -> Result<()> {
    let home = Home::new()?;
    home.session("ses_1", None)?;
    home.message("ses_1", 1, "user", json!({ "text": "Where?" }))?;
    home.message("ses_1", 2, "assistant", json!({ "content": [] }))?;
    home.part("ses_1", 2, 0, json!({ "type": "reasoning", "text": "Hm" }))?;
    home.part("ses_1", 2, 1, json!({ "type": "text", "text": "Th" }))?;
    let first = home.read("ses_1", None)?;
    let message = EntryKind::Message;
    assert!(first.whole);
    assert_eq!(
        first.entries[0].native_id.as_deref(),
        Some(r#"["opencode:ses_1","msg_1",false,"message"]"#)
    );
    assert_eq!(
        short(&first),
        [
            (Who::Human, message, "msg_1", "Where?"),
            (Who::Agent, message, "msg_2", "Th")
        ]
    );
    assert_eq!(first.entries[1].time, 2000);

    home.part("ses_1", 2, 1, json!({ "type": "text", "text": "There" }))?;
    let grown = home.read("ses_1", Some(&first.read_up_to))?;
    assert!(grown.whole);
    assert_eq!(short(&grown)[1].3, "There");
    assert_eq!(grown.entries.len(), 2);

    home.part("ses_1", 2, 2, json!({ "type": "text", "text": "Or here" }))?;
    let longer = home.read("ses_1", Some(&grown.read_up_to))?;
    assert!(longer.whole);
    assert_eq!(short(&longer)[1].3, "There\nOr here");

    let call = json!({ "type": "tool", "name": "read",
                       "state": { "status": "completed", "input": { "path": "/a" },
                                  "content": [{ "type": "text", "text": "secret output" }] } });
    home.part("ses_1", 2, 3, call)?;
    home.message("ses_1", 3, "user", json!({ "text": "Thanks" }))?;
    let more = home.read("ses_1", Some(&longer.read_up_to))?;
    assert!(!more.whole);
    assert_eq!(short(&more), [(Who::Human, message, "msg_3", "Thanks")]);
    assert_eq!(more.active, [2003].into_iter().collect());
    let same = home.read("ses_1", Some(&more.read_up_to))?;
    assert!(!same.whole && same.entries.is_empty());
    assert_eq!(same.read_up_to, more.read_up_to);

    let call = json!({ "type": "tool", "name": "read", "state": { "input": { "path": "/b" } } });
    home.part("ses_1", 4, 0, call)?;
    let early = home.read("ses_1", Some(&same.read_up_to))?;
    assert!(!early.whole && early.entries.is_empty());
    home.message("ses_1", 4, "assistant", json!({ "content": [] }))?;
    let last = home.read("ses_1", Some(&early.read_up_to))?;
    assert!(last.entries.is_empty());
    assert_eq!(last.active, [4000].into_iter().collect());
    Ok(())
}

#[test]
fn knows_the_parent_the_model_and_the_tokens() -> Result<()> {
    let home = Home::new()?;
    home.session("ses_1", None)?;
    home.session("ses_2", Some("ses_1"))?;
    home.message("ses_2", 1, "user", json!({ "text": "Count" }))?;
    let child = home.read("ses_2", None)?;
    assert_eq!(child.entries[0].who, Who::AgentBrief);
    assert_eq!(child.entries[0].to.as_deref(), Some("opencode:ses_2"));
    let about = child.about;
    assert_eq!(about.kind, ChatKind::Subagent);
    let parent = SourceId::new(App::OpenCode, "ses_1");
    assert_eq!(about.started_by, Some(parent));
    assert_eq!(about.provider.as_deref(), Some("go"));
    assert_eq!(about.model.as_deref(), Some("ember"));
    let tokens = Tokens {
        cached_in: 500,
        uncached_in: 17,
        output: 7,
    };
    assert_eq!(about.tokens, tokens);
    Ok(())
}

#[test]
fn a_brief_from_t3_is_an_agents_and_a_report_comes_back() -> Result<()> {
    let home = Home::new()?;
    home.session("ses_1", None)?;
    let brief = "[T3 Code: the agent in T3 thread \"a\" sent this message, not the user.]\n\nCount";
    home.message("ses_1", 1, "user", json!({ "text": brief }))?;
    home.message("ses_1", 2, "assistant", json!({ "content": [] }))?;
    let call = json!({ "type": "tool", "name": "subagent", "time": { "created": 2100, "completed": 2900 },
        "state": { "status": "completed", "input": { "description": "Counting" },
                   "content": [{ "type": "text", "text": "<task id=\"ses_9\" state=\"completed\">\n<task_result>\nThree\n</task_result>\n</task>" }] } });
    home.part("ses_1", 2, 0, call)?;
    let failed = json!({ "content": [], "error": { "message": "limit\nreached" } });
    home.message("ses_1", 3, "assistant", failed)?;
    let reports = "Delegated task node:d1 (Counting) in child thread d1 [completed]:\nThree";
    home.message("ses_1", 4, "user", json!({ "text": reports }))?;
    let read = home.read("ses_1", None)?;
    let message = EntryKind::Message;
    assert_eq!(
        short(&read),
        [
            (Who::AgentBrief, message, "msg_1", brief),
            (Who::Agent, message, "msg_2-0-report", "Three"),
            (
                Who::Injected,
                EntryKind::Shown,
                "msg_3-error",
                "limit\nreached"
            ),
            (Who::Agent, message, "msg_4", reports)
        ]
    );
    assert_eq!(read.entries[3].to.as_deref(), Some("opencode:ses_1"));
    assert_eq!(read.entries[1].to.as_deref(), Some("opencode:ses_1"));
    assert_eq!(read.entries[1].time, 2900);
    Ok(())
}

#[test]
fn a_session_that_was_carried_over_has_its_parts_in_the_message() -> Result<()> {
    let home = Home::new()?;
    home.session("ses_1", None)?;
    home.db
        .execute_batch("ALTER TABLE session_v2 ADD COLUMN revert TEXT")?;
    let content = json!([{ "type": "text", "text": "Trying" },
        { "type": "tool", "id": "call_1", "name": "bash", "time": { "created": 2500 },
          "state": { "status": "error", "input": { "command": "make" } } },
        { "type": "text", "text": "It failed" }]);
    home.message("ses_1", 1, "user", json!({ "text": "Build" }))?;
    home.message("ses_1", 2, "assistant", json!({ "content": content }))?;
    let read = home.read("ses_1", None)?;
    let message = EntryKind::Message;
    let asked = (Who::Human, message, "msg_1", "Build");
    let replied = |text| (Who::Agent, message, "msg_2", text);
    assert_eq!(short(&read), [asked, replied("Trying\nIt failed")]);
    assert_eq!(read.active, [2500].into_iter().collect());

    let marker = json!({ "messageID": "msg_2", "partID": "call_1" });
    home.db
        .execute("UPDATE session_v2 SET revert=?1", [marker.to_string()])?;
    let undo = home.read("ses_1", Some(&read.read_up_to))?;
    assert!(undo.whole);
    assert_eq!(short(&undo), [asked, replied("Trying")]);
    Ok(())
}

#[test]
fn a_database_without_sessions_is_an_error() -> Result<()> {
    let nowhere = tempfile::tempdir()?;
    assert!(open(nowhere.path())?.is_none());
    let home = Home::new()?;
    home.db.execute_batch("DROP TABLE session_v2")?;
    assert!(open(home.dir.path())?
        .context("no OpenCode")?
        .list()
        .is_err());
    Ok(())
}

#[test]
fn undo_and_redo_change_visibility_without_changing_messages() -> Result<()> {
    let home = Home::new()?;
    home.session("s", None)?;
    home.db
        .execute_batch("ALTER TABLE session_v2 ADD COLUMN revert TEXT")?;
    home.message("s", 1, "user", json!({"text":"first"}))?;
    home.message("s", 2, "assistant", json!({"error":{"message":"late"}}))?;
    home.part("s", 2, 0, json!({"type":"text","text":"early"}))?;
    home.part("s", 2, 1, json!({"type":"tool","id":"call","name":"Read"}))?;
    home.part("s", 2, 2, json!({"type":"text","text":"late"}))?;
    home.message("s", 3, "user", json!({"text":"third"}))?;
    let original = home.read("s", None)?;
    let change = |prev: &Reading, marker: Value| -> Result<Reading> {
        home.db.execute(
            "UPDATE session_v2 SET revert=?1",
            [(!marker.is_null()).then(|| marker.to_string())],
        )?;
        let read = home.read("s", Some(&prev.read_up_to))?;
        assert!(read.whole);
        let full = home.read("s", None)?;
        assert_eq!(read.entries, full.entries);
        Ok(read)
    };
    let undo = change(&original, json!({"messageID":"msg_2"}))?;
    assert_eq!(undo.entries.len(), 1);
    let partial = change(&undo, json!({"messageID":"msg_2","partID":"call"}))?;
    assert_eq!(partial.entries.len(), 2);
    assert_eq!(partial.entries[1].text, "early");
    let later = change(&partial, json!({"messageID":"msg_2","partID":"text:2"}))?;
    assert_eq!(later.entries.len(), 2);
    let redo = change(&later, Value::Null)?;
    assert_eq!(redo.entries, original.entries);
    Ok(())
}

#[test]
fn what_an_agent_tells_another_stays_with_the_one_it_went_to() -> Result<()> {
    let home = Home::new()?;
    home.session("ses_1", None)?;
    home.message("ses_1", 1, "assistant", json!({ "content": [] }))?;
    for (n, name, input) in [
        (0, "task", json!({ "prompt": "Count the pears" })),
        (
            1,
            "t3-code_t3_thread_send",
            json!({ "threadId": "pears", "message": "Only the ripe ones" }),
        ),
    ] {
        let state = json!({ "status": "completed", "input": input, "content": [] });
        let call = json!({ "type": "tool", "id": format!("call_{n}"), "name": name,
                           "time": { "created": 1000 + n }, "state": state });
        home.part("ses_1", 1, n, call)?;
    }
    let read = home.read("ses_1", None)?;
    assert!(read.entries.is_empty(), "{:?}", read.entries);
    assert_eq!(read.active, [1000, 1001].into_iter().collect());
    assert!(read.unknown.is_empty(), "{:?}", read.unknown);
    Ok(())
}

#[test]
fn same_length_edits_in_messages_and_text_parts_change_the_checkpoint() -> Result<()> {
    let home = Home::new()?;
    home.session("session", None)?;
    home.message("session", 1, "user", json!({"text":"red"}))?;
    home.message("session", 2, "assistant", json!({"content":[]}))?;
    home.part("session", 2, 0, json!({"type":"text","text":"sky"}))?;
    let before = home.read("session", None)?;
    let (boundary, rows) = before.read_up_to.split_once(':').unwrap();
    let mut rows: Value = serde_json::from_str(rows)?;
    rows["version"] = json!(0);
    let older = format!("{boundary}:{rows}");
    assert!(before.at_checkpoint(&older));
    assert!(!before.at_checkpoint(&format!("{}:{rows}", "x".repeat(64))));
    home.db.execute(
        "UPDATE session_message SET data=replace(data,'red','tan')",
        [],
    )?;
    let first = home.read("session", Some(&before.read_up_to))?;
    assert!(first.whole && first.entries[0].text == "tan");
    assert!(!first.at_checkpoint(&older));
    assert_ne!(first.read_up_to, before.read_up_to);
    home.part("session", 2, 0, json!({"type":"text","text":"sea"}))?;
    let second = home.read("session", Some(&first.read_up_to))?;
    assert!(second.whole && second.entries[1].text == "sea");
    assert_ne!(second.read_up_to, first.read_up_to);
    Ok(())
}
