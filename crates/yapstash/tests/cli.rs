use anyhow::{Context, Result};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    cell::Cell,
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{RwLock, RwLockReadGuard},
    time::{SystemTime, UNIX_EPOCH},
};
use store::{App, Details, Original, Reader, Save, SourceId, Text, Writer};

struct Lab {
    dir: tempfile::TempDir,
    saves: Cell<u32>,
}

/// A program that is just being started holds on for a moment to what the tests beside it have
/// open, also to the lock on their store. So nothing is started while a test writes.
static WRITING: RwLock<()> = RwLock::new(());

fn output(command: &mut Command) -> Result<Output> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let child = {
        let _starting = WRITING.write().unwrap_or_else(|e| e.into_inner());
        command.spawn()?
    };
    Ok(child.wait_with_output()?)
}

const START: i64 = 1_797_000_000;

fn at(second: i64) -> String {
    let time = chrono::DateTime::from_timestamp(START + second, 0).unwrap();
    time.format("%Y-%m-%dT%H:%M:%S.000Z").to_string()
}

impl Lab {
    fn new() -> Result<Self> {
        Ok(Self {
            dir: tempfile::tempdir()?,
            saves: Cell::new(0),
        })
    }
    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }
    fn db(&self) -> PathBuf {
        self.dir.path().join(format!("{}.db", self.saves.get()))
    }
    fn message(&self, chat: &str, second: i64, role: &str, text: &str) -> Result<()> {
        let db = self.t3()?;
        db.execute("INSERT OR IGNORE INTO orchestration_v2_projection_threads VALUES (?1,'p',?1,NULL,NULL,'{}')",[chat])?;
        let n: i64 = db.query_row("SELECT coalesce(max(ordinal),0)+1 FROM orchestration_v2_projection_turn_items WHERE thread_id=?", [chat], |r| r.get(0))?;
        let id = format!("{chat}-{n}");
        db.execute(
            "INSERT INTO orchestration_v2_projection_messages VALUES (?1,?2,?3,?4,?4,?5,NULL)",
            (
                &id,
                chat,
                role,
                at(second),
                json!({"text":text,"createdBy":"user"}).to_string(),
            ),
        )?;
        db.execute("INSERT INTO orchestration_v2_projection_turn_items VALUES (?1,?2,NULL,?3,?4 || '_message','completed',?5,?6,NULL)",
            (&id, chat, n, role, at(second), json!({"messageId":id}).to_string()))?;
        Ok(())
    }
    fn human(&self, chat: &str, second: i64, text: &str) -> Result<()> {
        self.message(chat, second, "user", text)
    }
    fn agent(&self, chat: &str, second: i64, text: &str) -> Result<()> {
        self.message(chat, second, "assistant", text)
    }
    fn title(&self, id: &str, title: &str) -> Result<()> {
        self.t3()?.execute(
            "UPDATE orchestration_v2_projection_threads SET title=? WHERE thread_id=?",
            (title, id),
        )?;
        Ok(())
    }

    fn t3(&self) -> Result<Connection> {
        let folder = self.home().join(".t3/userdata");
        fs::create_dir_all(&folder)?;
        let db = Connection::open(folder.join("statev2.sqlite"))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS projection_projects (project_id TEXT PRIMARY KEY,
                title TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS orchestration_command_receipts (
                command_id TEXT PRIMARY KEY, aggregate_kind TEXT,
                aggregate_id TEXT, command_type TEXT, accepted_at TEXT, status TEXT);
             CREATE TABLE IF NOT EXISTS orchestration_v2_projection_threads (
                thread_id TEXT PRIMARY KEY, project_id TEXT, title TEXT, archived_at TEXT,
                deleted_at TEXT, payload_json TEXT);
             CREATE TABLE IF NOT EXISTS orchestration_v2_projection_run_attempts (
                attempt_id TEXT PRIMARY KEY, thread_id TEXT, provider TEXT, payload_json TEXT);
             CREATE TABLE IF NOT EXISTS orchestration_v2_projection_provider_threads (
                provider_thread_id TEXT PRIMARY KEY, thread_id TEXT, payload_json TEXT, driver TEXT);
             CREATE TABLE IF NOT EXISTS orchestration_v2_projection_messages (
                message_id TEXT PRIMARY KEY, thread_id TEXT, role TEXT, created_at TEXT,
                updated_at TEXT, payload_json TEXT, run_id TEXT);
             CREATE TABLE IF NOT EXISTS orchestration_v2_projection_turn_items (
                turn_item_id TEXT PRIMARY KEY, thread_id TEXT, provider_thread_id TEXT,
                ordinal INTEGER, type TEXT, status TEXT, updated_at TEXT, payload_json TEXT, run_id TEXT);
             CREATE TABLE IF NOT EXISTS orchestration_v2_projection_runs (
                thread_id TEXT, status TEXT, run_id TEXT, payload_json TEXT);
             CREATE TABLE IF NOT EXISTS orchestration_v2_projection_runtime_requests (
                runtime_request_id TEXT PRIMARY KEY, payload_json TEXT);",
        )?;
        Ok(db)
    }
    fn thread(&self, id: &str, log: &str) -> Result<()> {
        let db = self.t3()?;
        let data = json!({ "modelSelection": { "instanceId": "claudeAgent", "model": "opus" },
            "lineage": { "parentThreadId": null } });
        db.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (?1, 'p', 'Maps of ' || ?1, NULL, NULL, ?2)",
            (id, data.to_string()),
        )?;
        let native = json!({ "createdAt": at(0),
            "nativeThreadRef": { "driver": "claudeAgent", "nativeId": log } });
        db.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES (?1, ?2, ?3, 'claudeAgent')",
            (format!("native-{log}"), id, native.to_string()),
        )?;
        Ok(())
    }
    fn delegate(&self, id: &str, by: &str, second: i64, brief: &str) -> Result<()> {
        let db = self.t3()?;
        let data = json!({ "modelSelection": { "instanceId": "codex", "model": "gpt" },
            "lineage": { "parentThreadId": by, "relationshipToParent": "subagent" } });
        db.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (?1, 'p', 'Maps of ' || ?1, NULL, NULL, ?2)",
            (id, data.to_string()),
        )?;
        self.in_thread(id, second, "user", brief)
    }
    fn in_thread(&self, id: &str, second: i64, role: &str, text: &str) -> Result<()> {
        let db = self.t3()?;
        let data = json!({ "text": text, "createdBy": "user" });
        db.execute(
            "INSERT INTO orchestration_v2_projection_messages VALUES (?1, ?2, ?3, ?4, ?4, ?5, NULL)",
            (format!("m{second}"), id, role, at(second), data.to_string()),
        )?;
        db.execute(
            "INSERT INTO orchestration_v2_projection_turn_items
             VALUES (?1, ?2, NULL, ?3, ?4 || '_message', 'completed', ?5, ?6, NULL)",
            (
                format!("i{second}"),
                id,
                second,
                role,
                at(second),
                json!({ "messageId": format!("m{second}") }).to_string(),
            ),
        )?;
        Ok(())
    }
    fn ran_in_thread(&self, id: &str, second: i64, command: &str, output: &str) -> Result<()> {
        let data = json!({ "startedAt": at(second), "input": command, "output": output,
            "nativeItemRef": { "nativeId": format!("call{second}") } });
        self.t3()?.execute(
            "INSERT INTO orchestration_v2_projection_turn_items
             VALUES (?1, ?2, NULL, ?3, 'command_execution', 'completed', ?4, ?5, NULL)",
            (
                format!("i{second}"),
                id,
                second,
                at(second),
                data.to_string(),
            ),
        )?;
        Ok(())
    }

    fn writer(&self) -> Result<(RwLockReadGuard<'static, ()>, Writer)> {
        let writing = WRITING.read().unwrap_or_else(|e| e.into_inner());
        Ok((writing, Writer::open(&self.db())?))
    }
    fn save(&self) -> Result<()> {
        self.save_live(&[])
    }
    fn save_live(&self, live: &[&str]) -> Result<()> {
        self.save_with(live, &[])
    }
    fn save_with(&self, live: &[&str], linked: &[&str]) -> Result<()> {
        self.saves.set(self.saves.get() + 1);
        let (_writing, mut db) = self.writer()?;
        let (mut ids, mut started) = (BTreeMap::new(), vec![]);
        for store in extract::open(&self.home())? {
            for found in store.list()? {
                let reading = store.read(&found, None)?;
                let about = reading.about;
                let details = Details {
                    app: found.id.store,
                    kind: about.kind,
                    started_by: None,
                    git: about.git,
                    title: about.title,
                    project: about.project,
                    provider: about.provider,
                    model: about.model,
                    finished: about.finished,
                    tokens: about.tokens,
                };
                let mut originals = vec![Original {
                    id: found.id.clone(),
                    location: found.location,
                    read_up_to: reading.read_up_to,
                    tokens: about.tokens,
                }];
                if linked.contains(&found.id.id.as_str()) {
                    originals.push(Original {
                        id: SourceId::new(App::Claude, format!("log-{}", found.id.id)),
                        location: "log".into(),
                        read_up_to: String::new(),
                        tokens: Default::default(),
                    });
                }
                let id = db.save(&Save {
                    chat: None,
                    details: &details,
                    originals: &originals,
                    text: Text::Append(&reading.entries),
                    active: reading.active,
                })?;
                ids.insert(found.id, id);
                started.extend(about.started_by.map(|by| (id, by, details)));
            }
        }
        for (id, by, mut details) in started {
            details.started_by = ids.get(&by).copied();
            db.save(&Save {
                chat: Some(id),
                details: &details,
                originals: &[],
                text: Text::Append(&[]),
                active: Default::default(),
            })?;
        }
        for source in ids.keys() {
            if source.store == App::T3 && !live.contains(&source.id.as_str()) {
                db.mark_gone(source, 1_797_900_000_000)?;
            }
        }
        db.set_saved_at(1_797_900_000_000)
    }
    fn gone(&self, store: App, id: &str) -> Result<()> {
        let (_writing, mut db) = self.writer()?;
        db.mark_gone(&SourceId::new(store, id), 1_797_900_000_000)?;
        Ok(())
    }

    fn run(&self, args: &[&str]) -> Result<Output> {
        let indexed = self.run_on(&self.db(), args)?;
        if args.first() != Some(&"search") || args.contains(&"--words") {
            return Ok(indexed);
        }
        self.compare_without_index(args, &indexed)?;
        Ok(indexed)
    }

    fn compare_without_index(&self, args: &[&str], indexed: &Output) -> Result<()> {
        let folder = tempfile::tempdir_in(self.dir.path())?;
        let plain = self.run_on(&self.without_index(folder.path())?, args)?;
        let said = |out: &Output| -> Vec<String> {
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            if let Ok(mut value) = serde_json::from_str::<Value>(&text) {
                value["next_cursor"] = json!(value["next_cursor"].is_null());
                value["visited_groups"] = Value::Null;
                return vec![value.to_string()];
            }
            let lines = text.lines().filter(|l| !l.contains("--cursor"));
            lines.map(str::to_owned).collect()
        };
        assert_eq!(said(&plain), said(indexed), "{args:?}");
        assert_eq!(plain.status, indexed.status, "{args:?}");
        Ok(())
    }

    fn without_index(&self, folder: &Path) -> Result<PathBuf> {
        let copy = folder.join("chats.db");
        Connection::open(self.db())?.execute("VACUUM INTO ?", [copy.to_str().unwrap()])?;
        Connection::open(&copy)?.execute_batch("DROP TABLE said; DROP TABLE titles")?;
        Ok(copy)
    }

    fn run_on(&self, db: &Path, args: &[&str]) -> Result<Output> {
        let before = fs::read(db)?;
        let out = output(
            Command::new(env!("CARGO_BIN_EXE_yapstash"))
                .arg("--home")
                .arg(self.home())
                .arg("--db")
                .arg(db)
                .args(args)
                .env("HOME", self.dir.path().join("nobody")),
        )?;
        assert!(before == fs::read(db)?, "{args:?} changed the store");
        Ok(out)
    }
    fn plain(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8(self.run(args)?.stdout)?)
    }
    fn ask(&self, args: &[&str]) -> Result<Value> {
        let out = self.run(&[args, &["--json"]].concat())?;
        serde_json::from_slice(&out.stdout)
            .with_context(|| String::from_utf8_lossy(&out.stderr).into_owned())
    }
    fn refs(&self, args: &[&str]) -> Result<Vec<String>> {
        let out = self.ask(args)?;
        assert!(out["error"].is_null(), "{args:?}: {out}");
        Ok(refs(&out))
    }
    fn error(&self, args: &[&str]) -> Result<String> {
        let out = self.run(&[args, &["--json"]].concat())?;
        assert!(!out.status.success(), "{args:?}");
        assert!(out.stderr.is_empty(), "{args:?}");
        let out: Value = serde_json::from_slice(&out.stdout)?;
        assert_eq!(out["results"], json!([]));
        Ok(out["error"].as_str().context("no error")?.to_owned())
    }
}

fn refs(out: &Value) -> Vec<String> {
    let rows = out["results"].as_array().unwrap().iter();
    rows.map(|r| r["ref"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn no_arguments_prints_the_same_help_as_help_flag() -> Result<()> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_yapstash"));
    let bare = output(&mut command)?;
    let help = output(command.arg("--help"))?;
    assert!(bare.status.success() && bare.stderr.is_empty());
    assert_eq!(bare.stdout, help.stdout);
    assert!(String::from_utf8(bare.stdout)?.contains("\nUsage: yapstash"));
    Ok(())
}

#[test]
fn plain_errors_go_to_stderr_and_json_is_opt_in() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    lab.save()?;
    let usage = lab.run(&["read"])?;
    assert_eq!(usage.status.code(), Some(2));
    assert!(usage.stdout.is_empty());
    assert!(String::from_utf8(usage.stderr)?.contains("\nUsage: yapstash read"));
    let missing = lab.run(&["read", "nothing"])?;
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
    assert!(String::from_utf8(missing.stderr)?.contains("unknown chat"));
    let literal = lab.run(&["read", "--", "--json"])?;
    assert!(!literal.status.success() && literal.stdout.is_empty());
    let json = lab.run(&["--json", "read"])?;
    assert_eq!(json.status.code(), Some(1));
    assert!(json.stderr.is_empty());
    let error: Value = serde_json::from_slice(&json.stdout)?;
    assert!(error["error"].as_str().unwrap().contains("Usage:"));
    Ok(())
}

#[test]
fn new_text_waits_for_the_next_save() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    lab.agent("one", 20, "The map is drawn")?;
    lab.save()?;
    lab.human("one", 30, "Add a river to the map")?;
    lab.human("two", 40, "Another map, please")?;

    let found = lab.ask(&["search", "map"])?;
    let expected = ["t3:one.N1", "t3:one.N2"];
    assert_eq!(refs(&found), expected);
    assert_eq!(found["complete"], true);
    assert!(lab.error(&["read", "two"])?.contains("unknown chat"));
    assert_eq!(found["searched"], json!(["t3"]));
    assert_eq!(found["saved_at"], "2026-12-22T00:40:00.000Z");
    assert!(lab
        .plain(&["search", "map"])?
        .contains("last saved 2026-12-22T00:40:00.000Z"));

    let around = ["read", "one.N2", "--before", "1", "--after", "1"];
    assert_eq!(lab.refs(&around)?, expected);
    assert_eq!(lab.refs(&["read", "one", "--last", "1"])?, ["t3:one.N2"]);
    lab.save()?;
    assert_eq!(
        lab.refs(&["search", "map"])?,
        ["t3:two.N1", "t3:one.N1", "t3:one.N2", "t3:one.N3",]
    );
    Ok(())
}

#[test]
fn only_removed_threads_resolve_even_when_provider_ids_overlap() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("atlas-main", 10, "Draw a harbour")?;
    lab.human("atlas-live", 20, "Hidden harbour")?;
    lab.save_live(&["atlas-main", "atlas-live"])?;
    let (writing, mut db) = lab.writer()?;
    let main = db.chat_of(&SourceId::new(App::T3, "atlas-main"))?.unwrap();
    let details = db.chat(main)?.unwrap().details;
    for (app, name, chat) in [
        (App::Claude, "atlas", None),
        (App::Codex, "atlas-linked", Some(main)),
        (App::OpenCode, "ses_atlas", None),
    ] {
        let source = SourceId::new(app, name);
        db.save(&Save {
            chat,
            details: &Details {
                app: if chat.is_some() { App::T3 } else { app },
                title: chat.and(details.title.clone()),
                ..details.clone()
            },
            originals: &[Original {
                id: source.clone(),
                location: name.into(),
                read_up_to: String::new(),
                tokens: Default::default(),
            }],
            text: Text::Append(&[]),
            active: Default::default(),
        })?;
        if chat.is_none() {
            db.mark_gone(&source, 1_797_900_000_000)?;
        }
    }
    db.mark_gone(&SourceId::new(App::T3, "atlas-main"), 1_797_900_000_000)?;
    drop((writing, db));
    for name in [
        "claude:atlas",
        "codex:atlas-linked",
        "atlas-linked",
        "ses_atlas",
        "atlas-live",
    ] {
        assert!(lab.error(&["read", name])?.contains("unknown chat"));
        assert!(lab
            .error(&["search", "--chat", name])?
            .contains("unknown chat"));
    }
    for args in [
        &["read", "atlas"][..],
        &["read", "t3:atlas.N1"],
        &["search", "harbour"],
        &["search", "--words", "harbour"],
        &["search", "--chat", "atlas"],
    ] {
        let out = lab.ask(args)?;
        assert_eq!(refs(&out), ["t3:atlas-main.N1"], "{out}");
        assert_eq!(out["searched"], json!(["t3"]));
        assert_eq!(out["results"][0]["state"], "deleted");
        assert!(!out.to_string().contains("atlas-linked"));
    }
    Ok(())
}

#[test]
fn shared_provider_session_keeps_t3_references_separate() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("first", 10, "Draw a river")?;
    lab.human("second", 20, "Draw a bridge")?;
    lab.save_live(&["first", "second"])?;
    let (writing, mut db) = lab.writer()?;
    let first = SourceId::new(App::T3, "first");
    let second = SourceId::new(App::T3, "second");
    let chat = db.chat_of(&first)?.unwrap();
    let details = db.chat(chat)?.unwrap().details;
    let mut entries = vec![];
    let mut originals = vec![];
    for id in [&first, &second] {
        let source = db.source(id)?.unwrap();
        originals.push(Original {
            id: id.clone(),
            location: source.location,
            read_up_to: source.read_up_to,
            tokens: source.tokens,
        });
        db.scan(source.chat, &Default::default(), |entry| {
            entries.push(entry);
            Ok(true)
        })?;
    }
    originals.push(Original {
        id: SourceId::new(App::Claude, "shared"),
        location: "shared".into(),
        read_up_to: String::new(),
        tokens: Default::default(),
    });
    db.save(&Save {
        chat: Some(chat),
        details: &details,
        originals: &originals,
        text: Text::Replace(&entries),
        active: Default::default(),
    })?;
    db.mark_gone(&first, 1_797_900_000_000)?;
    drop((writing, db));
    assert!(lab.refs(&["search", "Draw"])?.is_empty());
    assert!(lab.error(&["read", "first"])?.contains("unknown chat"));
    lab.gone(App::T3, "second")?;
    assert_eq!(
        lab.refs(&["search", "Draw"])?,
        ["t3:first.N1", "t3:second.N1"]
    );
    for (name, word) in [("first", "river"), ("second", "bridge")] {
        let reference = format!("t3:{name}.N1");
        for args in [
            &["read", name][..],
            &["read", &reference, "--before", "1", "--after", "1"],
            &["search", "--chat", name],
            &["search", "--words", word, "--chat", name],
        ] {
            assert_eq!(lab.refs(args)?, [reference.as_str()], "{args:?}");
        }
    }
    Ok(())
}

fn by_an_agent(lab: &Lab, message: &str) -> Result<()> {
    lab.t3()?.execute(
        "UPDATE orchestration_v2_projection_messages SET payload_json =
         json_set(payload_json, '$.createdBy', 'agent') WHERE message_id = ?1",
        [message],
    )?;
    Ok(())
}

fn told(lab: &Lab, from: &str, second: i64, tool: &str, input: Value) -> Result<()> {
    let data = json!({ "startedAt": at(second), "toolName": tool, "input": input });
    lab.t3()?.execute(
        "INSERT INTO orchestration_v2_projection_turn_items
         VALUES (?1, ?2, NULL, ?3, 'dynamic_tool', 'completed', ?4, ?5, NULL)",
        (
            format!("told{second}"),
            from,
            second,
            at(second),
            data.to_string(),
        ),
    )?;
    Ok(())
}

#[test]
fn a_message_between_agents_is_in_the_chat_it_went_to() -> Result<()> {
    let lab = Lab::new()?;
    let helper = "thread:delegated-task:helper";
    lab.thread("main", "log")?;
    lab.in_thread("main", 10, "user", "Please map the area")?;
    let task = json!({ "title": "Rivers", "task": "Draw the rivers" });
    told(&lab, "main", 20, "mcp__t3-code__delegate_task", task)?;
    lab.delegate(helper, "main", 21, "Draw the rivers")?;
    by_an_agent(&lab, "m21")?;
    for (second, id) in [(30, "m31"), (40, "m41")] {
        let more = json!({ "threadId": helper, "message": "Draw it in blue" });
        told(&lab, "main", second, "mcp__t3-code__t3_thread_send", more)?;
        lab.in_thread(helper, second + 1, "user", "Draw it in blue")?;
        by_an_agent(&lab, id)?;
    }
    lab.save()?;
    let to = |n: i64| format!("t3:{helper}.N{n}");
    let blue = ["search", "blue", "--started-by", "t3:main"];
    assert_eq!(lab.refs(&blue)?, [31, 41].map(to), "the same words twice");
    let brief = ["search", "rivers", "--kind", "all", "--who", "agent-brief"];
    assert_eq!(lab.refs(&brief)?, [to(21)]);
    assert_eq!(lab.refs(&["read", helper])?, [21, 31, 41].map(to));
    assert_eq!(lab.refs(&["read", "main"])?, ["t3:main.N10"]);
    Ok(())
}

#[test]
fn messages_named_by_their_references_are_read_together() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    for (second, text) in [(30, "The map is drawn"), (40, "In blue"), (50, "Look")] {
        lab.agent("one", second, text)?;
    }
    lab.save()?;
    let two = ["read", "one.N4", "one.N1"];
    let read = lab.ask(&two)?;
    assert_eq!(refs(&read), ["t3:one.N1", "t3:one.N4"]);
    assert_eq!(read["message_count"], 2);
    assert!(read["tool_count"].is_null());
    assert!(lab.plain(&two)?.starts_with("2 messages"));
    let around = [&two[..], &["--before", "1", "--after", "1"]].concat();
    assert_eq!(
        lab.refs(&around)?,
        ["N1", "N2", "N3", "N4"].map(|r| format!("t3:one.{r}"))
    );
    Ok(())
}

#[test]
fn a_thread_appears_only_after_its_removal() -> Result<()> {
    let lab = Lab::new()?;
    lab.thread("a", "log")?;
    lab.in_thread("a", 11, "user", "Draw a map")?;
    lab.ran_in_thread("a", 20, "draw --map", "All rivers drawn")?;
    lab.in_thread("a", 31, "assistant", "The map is drawn")?;
    lab.save_live(&["a"])?;
    assert!(lab.refs(&["search", "map"])?.is_empty());
    lab.gone(App::T3, "a")?;
    assert_eq!(lab.refs(&["search", "map"])?, ["t3:a.N11", "t3:a.N31"]);
    assert_eq!(
        lab.ask(&["search", "map", "--count"])?["by_source"],
        json!({"t3":2})
    );
    for old in ["t3:a.11", "t3:a.T20"] {
        assert!(lab.error(&["read", old])?.contains("Search for its words"));
    }
    assert_eq!(
        lab.ask(&["search", "maps", "--titles"])?["results"][0]["text"],
        "Maps of a"
    );
    assert!(lab.refs(&["search", "rivers"])?.is_empty());
    Ok(())
}

#[test]
fn pages_hide_nothing_while_chats_grow_and_go() -> Result<()> {
    let lab = Lab::new()?;
    for chat in 0..5 {
        for n in 0..7 {
            lab.human(
                &format!("c{chat}"),
                chat * 100 + n,
                &format!("map {chat} {n}"),
            )?;
        }
    }
    lab.save_with(&[], &["c2"])?;
    let whole = lab.refs(&["search", "map", "--limit", "100"])?;
    assert_eq!(whole.len(), 35);

    let (mut paged, mut next): (Vec<String>, Option<String>) = (vec![], None);
    for page in 0.. {
        let mut args = vec!["search", "map", "--limit", "4"];
        args.extend(next.iter().flat_map(|token| ["--cursor", token]));
        let out = lab.ask(&args)?;
        assert!(out["error"].is_null(), "{out}");
        assert_eq!(out["complete"], out["next_cursor"].is_null());
        paged.extend(refs(&out));
        next = out["next_cursor"].as_str().map(str::to_owned);
        match page {
            0 => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64 - START;
                for chat in ["c4", "c1"] {
                    lab.human(chat, now, "one more map")?;
                }
            }
            2 => lab.gone(App::Claude, "log-c2")?,
            _ => {}
        }
        if next.is_none() {
            break;
        }
    }
    for reference in &whole {
        assert!(paged.contains(reference), "{reference} is on no page");
    }

    let first = lab.ask(&["search", "map", "--limit", "4"])?;
    let token = first["next_cursor"].as_str().unwrap();
    assert_eq!(
        lab.refs(&["search", "map", "--limit", "9", "--cursor", token])?
            .len(),
        9
    );
    let rest = lab.refs(&["search", "map", "--cursor", token])?;
    for shown in [&["--chars", "8"][..], &["--full"]] {
        let next = [&["search", "map", "--cursor", token], shown].concat();
        assert_eq!(lab.refs(&next)?, rest);
    }
    let other = lab.error(&["search", "river", "--cursor", token])?;
    assert!(other.contains("different query"), "{other}");
    let old = lab.error(&["search", "map", "--cursor", "v3-a-b"])?;
    assert!(old.contains("Restart search"), "{old}");
    Ok(())
}

#[test]
fn every_filter_works_on_saved_text() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    lab.title("one", "Rivers")?;
    lab.agent("thread:subagent:worker", 15, "A map for the other agent")?;
    lab.agent("one", 20, "The MAP of 3 rivers")?;
    lab.agent("one", 25, "Anything else?")?;
    lab.save()?;

    let human = "t3:one.N1";
    let agent = "t3:one.N2";
    let worker = "t3:thread:subagent:worker.N1";
    for (args, expected) in [
        (&["map"][..], vec![human, agent]),
        (&["map", "--who", "human"], vec![human]),
        (&["map", "--who", "agent"], vec![agent]),
        (&["map", "rivers"], vec![agent]),
        (&["draw", "rivers", "--any"], vec![human, agent]),
        (&["--regex", r"map of \d"], vec![agent]),
        (&["map", "--since", &at(15)], vec![agent]),
        (&["map", "--until", &at(15)], vec![human]),
        (&["map", "--kind", "subagent"], vec![worker]),
        (&["map", "--kind", "all"], vec![human, agent, worker]),
        (&["map", "--chat", "one"], vec![human, agent]),
        (&["rivers", "--titles"], vec!["t3:one"]),
    ] {
        assert_eq!(
            lab.refs(&[&["search"], args].concat())?,
            expected,
            "{args:?}"
        );
    }
    let chats = lab.ask(&["search", "--who", "human", "--by-chat"])?;
    assert_eq!(chats["results"][0]["messages"], 1);
    assert_eq!(chats["results"][0]["assistants_after_last_human"], 2);
    let count = lab.ask(&["search", "draw", "rivers", "--any", "--count"])?;
    assert_eq!(count["terms"], json!({ "draw": 1, "rivers": 1 }));
    let short = lab.ask(&["search", "rivers", "--chars", "8"])?;
    assert_eq!(short["results"][0]["clipped"], true);
    assert!(lab
        .error(&["search", "map", "--chat", "nothing"])?
        .contains("unknown chat"));
    assert!(lab
        .error(&["search", "map", "--chat", "thread:subagent:worker"])?
        .contains("--kind subagent"));
    Ok(())
}

#[test]
fn damaged_lines_are_named() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw the map")?;
    lab.message("one", 15, "system", store::DAMAGED)?;
    lab.save()?;
    let found = lab.ask(&["search", "map"])?;
    assert_eq!(found["unreadable_records"], json!(["t3:one.Med32547b55da"]));
    Ok(())
}

#[test]
fn t3_handoff_requires_recorded_removal_even_after_seven_days() -> Result<()> {
    let lab = Lab::new()?;
    lab.thread("a", "log")?;
    lab.in_thread("a", 10, "user", "Draw a map")?;
    for settled in [false, true] {
        if settled {
            lab.t3()?.execute_batch(
                "UPDATE orchestration_v2_projection_threads SET payload_json =
                 json_set(payload_json, '$.settledOverride', 'settled', '$.settledAt', '2026-12-12T00:00:00Z');"
            )?;
        }
        lab.save_live(&["a"])?;
        assert!(lab.refs(&["search", "map", "--kind", "all"])?.is_empty());
        assert!(lab.refs(&["search", "--words", "map"])?.is_empty());
        assert!(lab.refs(&["search", "maps", "--titles"])?.is_empty());
        for name in [
            "t3:a",
            "a",
            "claude:log",
            "log",
            "t3:a.N10",
            "claude:log.L1",
        ] {
            assert!(!lab.run(&["read", name])?.status.success(), "{name}");
        }
        assert!(!lab
            .run(&["search", "--chat", "claude:log"])?
            .status
            .success());
    }
    fs::write(
        lab.home().join(".t3/userdata/statev2.sqlite"),
        "not a database",
    )?;
    assert!(lab.refs(&["search", "map"])?.is_empty());
    lab.gone(App::T3, "a")?;
    assert_eq!(lab.refs(&["search", "map"])?, ["t3:a.N10"]);
    assert!(lab.error(&["read", "log"])?.contains("unknown chat"));
    Ok(())
}

#[test]
fn both_paths_have_to_be_given_and_nothing_is_created() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    let program = || Command::new(env!("CARGO_BIN_EXE_yapstash"));
    let missing = lab.dir.path().join("missing.db");
    let run = |home: Option<PathBuf>, db: Option<&PathBuf>| -> Result<bool> {
        let mut command = program();
        command.args(["search", "map"]).env("HOME", lab.home());
        command.args(home.iter().flat_map(|h| ["--home".as_ref(), h.as_os_str()]));
        command.args(db.iter().flat_map(|d| ["--db".as_ref(), d.as_os_str()]));
        Ok(output(&mut command)?.status.success())
    };
    assert!(!run(Some(lab.home()), Some(&missing))?);
    assert!(!missing.exists());
    lab.save()?;
    assert!(run(Some(lab.home()), Some(&lab.db()))?);
    assert!(!run(None, Some(&lab.db()))?);
    assert!(!run(Some(lab.home()), None)?);
    assert!(run(Some(lab.dir.path().join("nobody")), Some(&lab.db()))?);
    Ok(())
}

#[test]
fn a_damaged_checkpoint_stops_the_next_save_and_not_a_read_of_another_chat() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 1, "map")?;
    lab.human("two", 2, "sky")?;
    lab.save_with(&[], &["two"])?;
    {
        let _writing = WRITING.write().unwrap_or_else(|e| e.into_inner());
        let db = Connection::open(lab.db())?;
        assert_eq!(
            db.execute("UPDATE sources SET read_up_to=x'00' WHERE id='two'", [])?,
            1
        );
    }
    assert!(lab.plain(&["read", "t3:one"])?.contains("map"));
    let error = Reader::open(&lab.db())?.sources().unwrap_err();
    assert!(format!("{error:#}").contains("invalid frame"), "{error:#}");
    Ok(())
}

#[test]
fn aggregates_include_the_oldest_chat_even_when_it_ranks_first() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("oldest", 1, "map")?;
    lab.human("oldest", 2, "map")?;
    for i in 0..256 {
        lab.human(&format!("newer-{i}"), i + 3, "map")?;
    }
    lab.save()?;

    let count = lab.ask(&["search", "map", "--count"])?;
    assert_eq!(count["by_source"], json!({"t3": 258}));
    let ranked = lab.ask(&["search", "map", "--by-chat", "--limit", "1"])?;
    assert_eq!(ranked["results"][0]["chat"], "t3:oldest");
    assert_eq!(ranked["omitted_groups"], 256);
    Ok(())
}

#[test]
fn pages_of_any_size_give_the_same_results() -> Result<()> {
    let lab = Lab::new()?;
    lab.thread("a", "log")?;
    for n in 0..6 {
        lab.in_thread("a", n * 10 + 1, "user", &format!("map {n}"))?;
    }
    lab.human("other", 80, "map")?;
    lab.save()?;
    for more in [&[][..], &["--chat", "a"]] {
        let search = [&["search", "map"], more].concat();
        let whole = lab.refs(&search)?;
        assert!(whole.len() >= 6);
        let (mut paged, mut next) = (vec![], None::<String>);
        for _ in 0..=whole.len() {
            let mut args = [&search[..], &["--limit", "1"]].concat();
            args.extend(next.iter().flat_map(|token| ["--cursor", token]));
            let out = lab.ask(&args)?;
            paged.extend(refs(&out));
            next = out["next_cursor"].as_str().map(str::to_owned);
            if next.is_none() {
                break;
            }
        }
        assert_eq!(paged, whole);
    }
    Ok(())
}

#[test]
fn paging_ends_when_a_chat_never_stops_growing() -> Result<()> {
    let lab = Lab::new()?;
    for n in 0..5 {
        lab.human("one", n, "map")?;
        lab.human("two", n, "map")?;
    }
    lab.save()?;
    let later = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64 - START + 1000;
    let mut next = None::<String>;
    let mut all = vec![];
    for page in 0..20 {
        let mut args = vec!["search", "map", "--limit", "1"];
        args.extend(next.iter().flat_map(|token| ["--cursor", token]));
        let out = lab.ask(&args)?;
        all.extend(refs(&out));
        next = out["next_cursor"].as_str().map(str::to_owned);
        if next.is_none() {
            all.sort();
            all.dedup();
            assert_eq!(all.len(), 10);
            return Ok(());
        }
        lab.human("one", later + page, "map")?;
        lab.save()?;
    }
    panic!("there was always another page");
}

#[test]
fn a_page_has_a_limit_in_bytes_but_always_one_result() -> Result<()> {
    let lab = Lab::new()?;
    for (n, text) in [
        "x".repeat(70_000),
        "é".repeat(20_000),
        "y".repeat(30_000),
        "end".into(),
    ]
    .iter()
    .enumerate()
    {
        lab.human("one", n as i64, text)?;
    }
    lab.save()?;
    let mut args = vec!["search".to_owned(), "--full".into()];
    for expected in [&["N1"][..], &["N2"], &["N3", "N4"]] {
        let out = lab.ask(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
        let expected: Vec<_> = expected.iter().map(|r| format!("t3:one.{r}")).collect();
        assert_eq!(refs(&out), expected);
        if let Some(token) = out["next_cursor"].as_str() {
            args.truncate(2);
            args.extend(["--cursor".into(), token.to_owned()]);
        }
    }
    Ok(())
}

#[test]
fn an_excerpt_is_cut_around_the_match() -> Result<()> {
    let lab = Lab::new()?;
    lab.human(
        "one",
        10,
        &format!("{}needle{} END", "ä".repeat(400), "ü".repeat(200)),
    )?;
    lab.save()?;
    let found = lab.ask(&["search", "needle", "--chars", "16"])?;
    let row = &found["results"][0];
    let text = row["text"].as_str().unwrap();
    assert!(
        text.contains("needle") && text.chars().count() == 16,
        "{text}"
    );
    assert_eq!(
        (&row["clipped"], &row["left_clipped"]),
        (&json!(true), &json!(true))
    );
    assert!(lab.plain(&["search", "needle"])?.contains("[excerpt]"));
    let whole = lab.ask(&["read", "one.N1"])?;
    assert!(whole["results"][0]["text"]
        .as_str()
        .unwrap()
        .ends_with("END"));
    Ok(())
}

#[test]
fn a_rewritten_log_does_not_override_the_snapshot() -> Result<()> {
    let lab = Lab::new()?;
    for n in 0..3 {
        lab.human("one", n, "an old map")?;
    }
    lab.save()?;
    lab.t3()?.execute_batch("DELETE FROM orchestration_v2_projection_messages; DELETE FROM orchestration_v2_projection_turn_items;")?;
    for n in 0..3 {
        lab.human("one", 20 + n, "a new map")?;
    }
    let found = lab.ask(&["search", "map"])?;
    assert_eq!(found["returned"], 3);
    assert_eq!(found["results"][0]["text"], "an old map");
    Ok(())
}

#[test]
fn a_log_that_lost_lines_does_not_hide_what_was_saved() -> Result<()> {
    let lab = Lab::new()?;
    for n in 0..9 {
        lab.human("one", n, &format!("map {n}"))?;
    }
    lab.save()?;
    lab.t3()?.execute(
        "DELETE FROM orchestration_v2_projection_messages WHERE rowid > 2",
        [],
    )?;
    for args in [&["search", "map"][..], &["read", "one"]] {
        let found = lab.ask(args)?;
        assert_eq!(found["returned"], 9, "{found}");
        assert_eq!(found["saved_only"], true);
    }
    Ok(())
}

#[test]
fn a_save_that_was_killed_is_not_in_the_way() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    lab.save_with(&[], &["one"])?;
    let (copy, beside) = (lab.dir.path().join("2.db"), |db: &PathBuf| {
        PathBuf::from(format!("{}-wal", db.display()))
    });
    {
        let _writing = WRITING.read().unwrap_or_else(|e| e.into_inner());
        let db = Connection::open(lab.db())?;
        db.execute_batch(
            "PRAGMA cache_size=1;
             BEGIN;
             UPDATE chats SET title='Half';
             CREATE TABLE half(x);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<100)
             INSERT INTO half SELECT randomblob(10000) FROM n;",
        )?;
        fs::copy(lab.db(), &copy)?;
        fs::copy(beside(&lab.db()), beside(&copy))?;
    }
    assert!(fs::metadata(beside(&copy))?.len() > 500_000);
    lab.saves.set(2);
    for args in [["search", "map"], ["read", "one"]] {
        let found = lab.ask(&args)?;
        assert_eq!(refs(&found), ["t3:one.N1"], "{found}");
        assert_eq!(found["saved_at"], "2026-12-22T00:40:00.000Z");
    }
    assert!(lab.refs(&["search", "half", "--titles"])?.is_empty());
    Ok(())
}

#[test]
fn what_is_known_about_a_chat_is_shown() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    lab.agent("one", 20, "The map is drawn")?;
    lab.title("one", "Rivers")?;
    lab.t3()?.execute_batch("INSERT INTO projection_projects VALUES ('p','/code/maps');
    UPDATE orchestration_v2_projection_threads SET payload_json=json_object('modelSelection',json_object('model','opus'));")?;
    lab.save()?;
    let read = lab.ask(&["read", "one.N1"])?;
    let chat = &read["chats"][0];
    for (key, value) in [
        ("chat", "t3:one"),
        ("title", "Rivers"),
        ("app", "t3"),
        ("kind", "main"),
        ("project", "/code/maps"),
        ("model", "opus"),
        ("state", "deleted"),
        ("started_at", "2026-12-11T14:40:10.000Z"),
        ("last_at", "2026-12-11T14:40:20.000Z"),
    ] {
        assert_eq!(chat[key], value, "{key} {chat}");
    }
    assert!(chat.get("tokens").is_none());
    assert!(!lab.plain(&["read", "one"])?.contains("Tokens:"));
    for args in [&["rivers", "--titles"][..], &["map", "--by-chat"]] {
        let found = lab.ask(&[&["search"], args].concat())?;
        assert_eq!(found["results"][0]["project"], "/code/maps");
        assert_eq!(found["results"][0]["app"], "t3");
    }
    for args in [
        &["read", "one", "--count"][..],
        &["search", "rivers", "--titles"],
        &["search", "map", "--by-chat"],
    ] {
        let text = lab.plain(args)?;
        assert!(text.contains("t3 · main · /code/maps · opus"), "{text}");
    }
    Ok(())
}

#[test]
fn agents_are_found_from_their_chat_and_back() -> Result<()> {
    let lab = Lab::new()?;
    let helper = "thread:delegated-task:helper";
    lab.thread("main", "log")?;
    lab.in_thread("main", 10, "user", "Draw a map")?;
    lab.delegate(helper, "main", 20, "Draw the rivers of the map")?;
    lab.delegate(
        "thread:subagent:worker",
        "main",
        30,
        "Draw the hills of the map",
    )?;
    lab.human("other", 40, "Another map")?;
    let agents = [
        "t3:thread:delegated-task:helper",
        "t3:thread:subagent:worker",
    ];
    lab.save_live(&["main", helper])?;
    assert!(lab.ask(&["read", "thread:subagent:worker"])?["chats"][0]["started_by"].is_null());
    lab.gone(App::T3, "main")?;
    assert_eq!(
        lab.ask(&["read", "t3:main"])?["chats"][0]["started_count"],
        1
    );
    lab.gone(App::T3, helper)?;
    let all = |args: &[&str]| -> Result<Vec<String>> {
        let mut found = lab.refs(args)?;
        found.sort();
        Ok(found)
    };
    let briefs = all(&["search", "map", "--started-by", "main"])?;
    assert_eq!(
        briefs,
        [
            "t3:thread:delegated-task:helper.N20",
            "t3:thread:subagent:worker.N30"
        ]
    );
    let read = lab.ask(&["read", "t3:main"])?;
    let chat = &read["chats"][0];
    assert_eq!(chat["started_count"], 2);
    let started = chat["started"].as_array().unwrap().iter();
    let mut started: Vec<_> = started.map(|c| c["chat"].as_str().unwrap()).collect();
    started.sort();
    assert_eq!(started, agents);
    for agent in agents {
        let read = lab.ask(&["read", agent])?;
        assert_eq!(read["chats"][0]["started_by"]["chat"], "t3:main");
        assert!(lab.plain(&["read", agent])?.contains("Started by t3:main"));
    }
    assert_eq!(
        lab.refs(&["search", "helper", "--titles"])?,
        ["t3:thread:delegated-task:helper"]
    );
    assert!(lab.refs(&["search", "rivers"])?.is_empty());
    let none = lab.error(&["search", "--started-by", "other"])?;
    assert!(none.contains("started no other chat"), "{none}");
    Ok(())
}

#[test]
fn started_by_follows_nested_agents_once_even_in_a_cycle() -> Result<()> {
    let lab = Lab::new()?;
    lab.delegate("root", "leaf", 10, "map root")?;
    lab.delegate("middle", "root", 20, "delegate again")?;
    lab.delegate("leaf", "middle", 30, "map leaf")?;
    lab.delegate("sibling", "root", 40, "map sibling")?;
    lab.human("unrelated", 50, "map")?;
    lab.save()?;
    assert_eq!(
        lab.refs(&["search", "map", "--started-by", "root"])?,
        ["t3:sibling.N40", "t3:leaf.N30"]
    );
    Ok(())
}

#[test]
fn dialogs_and_plans_are_found_by_their_type() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    let db = lab.t3()?;
    for (n, kind, body) in [
        (
            20,
            "user_input_request",
            json!({"questions":[{"id":"0","question":"Which map?"}],"requestId":"r","responseMode":"dialog","completedAt":at(21)}),
        ),
        (30, "proposed_plan", json!({"markdown":"Plan of a map"})),
    ] {
        let mut body = body;
        body["startedAt"] = json!(at(n));
        db.execute("INSERT INTO orchestration_v2_projection_turn_items VALUES (?1,'one',NULL,?2,?3,'completed',?4,?5,NULL)",(format!("i{n}"),n,kind,at(n),body.to_string()))?;
    }
    db.execute(
        "INSERT INTO orchestration_v2_projection_runtime_requests VALUES ('r',?1)",
        [json!({"answers":{"0":["Rivers"]}}).to_string()],
    )?;
    lab.save()?;
    for (types, expected) in [
        (&["question"][..], &["Q20"][..]),
        (&["answer"], &["A20"]),
        (&["plan"], &["P30"]),
        (&["plan", "question"], &["Q20", "P30"]),
        (&["message"], &["N1"]),
        (&["shown"], &[]),
    ] {
        let expected: Vec<_> = expected.iter().map(|r| format!("t3:one.{r}")).collect();
        let types: Vec<_> = types.iter().flat_map(|t| ["--type", t]).collect();
        assert_eq!(lab.refs(&[&["search"], &types[..]].concat())?, expected);
        assert_eq!(
            lab.refs(&[&["read", "one"], &types[..]].concat())?,
            expected
        );
    }
    assert_eq!(lab.refs(&["read", "one.Q20"])?, ["t3:one.Q20"]);
    Ok(())
}

#[test]
fn a_notice_that_names_an_agent_is_found_like_a_message() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    lab.message(
        "one",
        20,
        "system",
        "Delegated task node:1 in child thread helper completed",
    )?;
    lab.message("one", 30, "system", "Stop hook feedback")?;
    lab.save()?;
    let all = ["t3:one.N1", "t3:one.Med32547b55da", "t3:one.Mde0c417368bb"];
    assert_eq!(lab.refs(&["search", "helper"])?, all[1..2]);
    assert_eq!(lab.refs(&["read", "one"])?, all[..2]);
    assert_eq!(lab.refs(&["search", "--who", "injected"])?, all[1..]);
    let help = lab.plain(&["search", "--help"])?;
    assert!(help.contains("everyone but injected"), "{help}");
    Ok(())
}

#[test]
fn the_words_say_what_is_meant() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    lab.save()?;
    let one = lab.plain(&["search", "map"])?;
    assert!(
        one.starts_with("1 message in 1 chat  ·  complete  ·"),
        "{one}"
    );
    lab.human("one", 20, "Another map")?;
    lab.save()?;
    let two = lab.plain(&["search", "map"])?;
    assert!(two.starts_with("2 messages in 1 chat  ·"), "{two}");
    let page = lab.plain(&["search", "map", "--limit", "1"])?;
    assert!(
        page.starts_with("1 result on this page  ·  more on the next page"),
        "{page}"
    );

    let unknown = lab.error(&["read", "nothing"])?;
    assert!(unknown.contains("To find a chat"), "{unknown}");
    let date = lab.error(&["search", "map", "--since", "yesterday"])?;
    assert!(
        date.contains("--since") && date.contains("yesterday") && date.contains("2026-12-17"),
        "{date}"
    );
    let (search, read) = (
        lab.plain(&["search", "--help"])?,
        lab.plain(&["read", "--help"])?,
    );
    assert!(search.contains("--by-chat") && !search.contains("--before"));
    assert!(read.contains("--before") && !read.contains("--by-chat"));
    Ok(())
}

#[test]
fn options_that_make_no_sense_together_are_refused() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    lab.save()?;
    for args in [
        &["search", "--regex", "("][..],
        &["search", "--regex"],
        &["search", "map", "--tools"],
        &["read", "one", "--tools"],
        &["search", "map", "--live", "--dead"],
        &["search", "map", "--chars", "0"],
        &["search", "map", "--limit", "0"],
        &["search", "map", "--count", "--limit", "3"],
        &["search", "map", "--last", "3"],
        &["search", "map", "--no-index"],
        &["search", "--words"],
        &["search", "--words", "?!"],
        &["search", "--words", "map", "--any"],
        &["search", "--words", "map", "--count"],
        &["search", "--words", "map", "--titles"],
        &["search", "--words", "map", "--who", "injected"],
        &["read", "one", "--no-index"],
        &[
            "search",
            "map",
            "--since",
            "2026-12-02",
            "--until",
            "2026-12-01",
        ],
        &["search", " "],
        &["read"],
        &["read", "one", "--before", "1"],
        &["read", "one.N9"],
        &["read", "one.T1"],
        &["read", "one", "--limit", "3"],
    ] {
        assert!(!lab.error(args)?.is_empty());
    }
    Ok(())
}

#[test]
fn words_find_the_chat_that_has_the_most_of_them() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("most", 10, "Draw a map")?;
    lab.agent("most", 11, "Which rivers and bridges should be on the map?")?;
    lab.agent("most", 12, "The map has all rivers and bridges now")?;
    lab.human("older", 20, "A river on a map")?;
    lab.human("newer", 30, "Mapping one river")?;
    lab.human("one", 40, "map map map")?;
    lab.human("none", 50, "Tune the piano")?;
    lab.human(
        "thread:subagent:worker",
        60,
        "Draw a bridge over the river on the map",
    )?;
    lab.save()?;
    let search = ["search", "--words", "river", "bridge MAP", "zebra"];
    let found = lab.ask(&search)?;
    assert_eq!(
        refs(&found),
        ["t3:most.N3", "t3:newer.N1", "t3:older.N1", "t3:one.N1"]
    );
    assert_eq!(found["words"], json!(["river", "bridge", "map", "zebra"]));
    assert_eq!(found["complete"], true);
    let first = &found["results"][0];
    assert_eq!(
        (&first["words"], &first["chat"]),
        (&json!(3), &json!("t3:most"))
    );
    assert_eq!(first["app"], "t3");

    let plain = lab.plain(&search)?;
    assert!(
        plain.starts_with("4 chats on this page  ·  complete  ·"),
        "{plain}"
    );
    assert!(plain.contains("3 of 4 words  t3:most"), "{plain}");

    let all = lab.refs(&[&search[..], &["--kind", "all"]].concat())?;
    assert_eq!(all[0], "t3:thread:subagent:worker.N1");
    assert_eq!(all.len(), 5);
    let agents = lab.refs(&[&search[..], &["--kind", "subagent"]].concat())?;
    assert_eq!(agents, ["t3:thread:subagent:worker.N1"]);

    let human = lab.refs(&[&search[..], &["--who", "human"]].concat())?;
    assert_eq!(
        human,
        ["t3:newer.N1", "t3:older.N1", "t3:one.N1", "t3:most.N1"]
    );
    let before = lab.refs(&[&search[..], &["--until", &at(11)]].concat())?;
    assert_eq!(before, ["t3:most.N2"]);
    assert_eq!(lab.refs(&["search", "--words", "zebra"])?.len(), 0);

    let long = format!(
        "{}a zebra searched_for the café{}",
        "the map ".repeat(200),
        " ok".repeat(200)
    );
    lab.human("long", 70, &long)?;
    lab.save()?;
    for words in [&["the", "zebra", "map"][..], &["searching"], &["cafe"]] {
        let found = lab.ask(&[&["search", "--words"], words].concat())?;
        let text = found["results"][0]["text"].as_str().unwrap();
        assert!(text.contains("a zebra searched_for the café"), "{text}");
    }
    Ok(())
}

#[test]
fn a_page_of_words_does_not_depend_on_the_next_one() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("new", 20, "Draw a map")?;
    lab.human("old", 10, &format!("map {}", "x".repeat(3 << 20)))?;
    lab.save()?;
    let found = lab.ask(&["search", "--words", "map", "--full", "--limit", "1"])?;
    assert_eq!(refs(&found), ["t3:new.N1"]);
    assert!(found["next_cursor"].is_string());
    Ok(())
}

#[test]
fn words_name_damaged_lines_in_the_chats_they_show() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    lab.message("one", 15, "system", store::DAMAGED)?;
    lab.human("one", 20, "Add a river")?;
    lab.human("two", 30, "Paint a bridge")?;
    lab.save()?;
    let exact = lab.ask(&["search", "map"])?;
    assert_eq!(exact["unreadable_records"].as_array().unwrap().len(), 1);
    let found = lab.ask(&["search", "--words", "map"])?;
    assert_eq!(found["unreadable_records"], exact["unreadable_records"]);
    let other = lab.ask(&["search", "--words", "bridge"])?;
    assert!(other["unreadable_records"].is_null());
    Ok(())
}

#[test]
fn words_are_found_in_titles_and_once_in_a_linked_chat() -> Result<()> {
    let lab = Lab::new()?;
    lab.thread("a", "log")?;
    lab.in_thread("a", 11, "user", "Draw a harbour")?;
    lab.human("other", 20, "Paint a harbour")?;
    lab.save_live(&["a"])?;
    assert_eq!(lab.refs(&["search", "--words", "harbour", "map"])?.len(), 1);
    lab.gone(App::T3, "a")?;
    let found = lab.ask(&["search", "--words", "map", "a"])?;
    assert_eq!(found["results"][0]["who"], "title");
    assert_eq!(found["results"][0]["chat"], "t3:a");
    assert_eq!(found["results"][0]["words"], 2);
    assert_eq!(lab.refs(&["search", "--words", "harbour"])?.len(), 2);
    let human = ["search", "--words", "map", "--who", "human"];
    assert!(lab.refs(&human)?.is_empty());
    Ok(())
}

#[test]
fn pages_of_words_go_through_all_chats_until_a_save() -> Result<()> {
    let lab = Lab::new()?;
    for n in 0..23 {
        let more = ["", " of a river", " of a river and a bridge"][n % 3];
        lab.human(&format!("c{n:02}"), n as i64, &format!("map{more}"))?;
    }
    lab.save_with(&[], &["c05"])?;
    let search = ["search", "--words", "river", "map", "bridge"];
    let whole = lab.refs(&[&search[..], &["--limit", "50"]].concat())?;
    assert_eq!(whole.len(), 23);
    assert_eq!(lab.refs(&search)?, whole[..10]);
    for limit in ["1", "7", "23"] {
        let (mut paged, mut next) = (vec![], None::<String>);
        loop {
            let mut args = [&search[..], &["--limit", limit]].concat();
            args.extend(next.iter().flat_map(|token| ["--cursor", token]));
            let out = lab.ask(&args)?;
            paged.extend(refs(&out));
            next = out["next_cursor"].as_str().map(str::to_owned);
            if next.is_none() {
                break;
            }
        }
        assert_eq!(paged, whole, "{limit}");
    }
    let page = lab.ask(&search)?;
    let token = page["next_cursor"].as_str().unwrap();
    let other = lab.error(&["search", "--words", "map", "--cursor", token])?;
    assert!(other.contains("different query"), "{other}");
    let more = [&search[..], &["--cursor", token]].concat();
    let (writing, mut db) = lab.writer()?;
    let c05 = SourceId::new(App::T3, "c05");
    let chat = db.chat_of(&c05)?.unwrap();
    let details = db.chat(chat)?.unwrap().details;
    let source = db.source(&c05)?.unwrap();
    let original = Original {
        id: c05,
        location: source.location,
        read_up_to: source.read_up_to,
        tokens: source.tokens,
    };
    let mut entries = vec![];
    db.scan(chat, &Default::default(), |e| {
        entries.push(e);
        Ok(true)
    })?;
    entries[0].reference = "t3:c05.N2".into();
    entries[0].time += 900_000;
    entries[0].text = "map of a harbour".into();
    db.save(&Save {
        chat: Some(chat),
        details: &details,
        originals: &[original],
        text: Text::Append(&entries),
        active: Default::default(),
    })?;
    db.mark_gone(&SourceId::new(App::T3, "c05"), 1_797_900_000_000)?;
    drop((writing, db));
    let late = lab.error(&more)?;
    assert!(late.contains("changed since the last page"), "{late}");
    let new = lab.refs(&["search", "--words", "harbour"])?;
    assert_eq!(new, ["t3:c05.N2"]);
    Ok(())
}

#[test]
fn a_chat_that_cannot_be_read_does_not_stop_a_search_for_words() -> Result<()> {
    let lab = Lab::new()?;
    lab.thread("a", "log")?;
    lab.in_thread("a", 10, "user", &"a long story harbour ".repeat(60_000))?;
    lab.in_thread("a", 21, "user", "Draw a boat")?;
    lab.human("other", 30, "Paint a harbour")?;
    lab.save_with(&[], &["a"])?;
    let search = ["search", "--words", "harbour"];
    assert_eq!(lab.refs(&search)?.len(), 2);
    let db = Connection::open(lab.db())?;
    let damaged = "UPDATE blocks SET body=x'00' WHERE length(body)=(SELECT max(length(body)) FROM blocks WHERE chat_id=(SELECT chat_id FROM blocks GROUP BY 1 HAVING count(*)>1))";
    assert_eq!(db.execute(damaged, [])?, 1);
    drop(db);
    {
        let (_writing, mut db) = lab.writer()?;
        assert_eq!(db.rebuild_index()?, 1);
    }
    let found = lab.ask(&search)?;
    assert_eq!(refs(&found), ["t3:other.N1"]);
    assert_eq!(found["missing_parts"], 1);
    assert!(lab
        .plain(&search)?
        .contains("1 part of the saved chats could not be read"));
    let exact = lab.ask(&["search", "story"])?;
    assert_eq!(exact["unreadable_chats"][0]["chat"], "t3:a");
    Ok(())
}

#[test]
fn a_search_skips_and_names_a_chat_that_cannot_be_read() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("bad", 30, "Paint a harbour with violet otters")?;
    lab.title("bad", "Otters")?;
    lab.human("new", 40, "Paint a harbour at night")?;
    lab.human("old", 10, "Draw a harbour and a map")?;
    lab.save()?;
    let everywhere = ["search", "harbour"];
    assert_eq!(
        lab.refs(&everywhere)?,
        ["t3:new.N1", "t3:bad.N1", "t3:old.N1"]
    );
    let healthy = lab.ask(&everywhere)?;
    assert_eq!(healthy["complete"], true);
    assert!(healthy["unreadable_chats"].is_null());

    let db = Connection::open(lab.db())?;
    db.execute_batch("DROP TRIGGER blocks_update")?;
    let damaged =
        "UPDATE blocks SET body=x'00' WHERE chat_id=(SELECT chat_id FROM sources WHERE id='bad')";
    assert_eq!(db.execute(damaged, [])?, 1);
    drop(db);

    for search in [
        &everywhere[..],
        &["search", "--words", "harbour"],
        &["search", "--regex", "harb.ur"],
    ] {
        let found = lab.ask(search)?;
        assert_eq!(refs(&found), ["t3:new.N1", "t3:old.N1"], "{search:?}");
        assert_eq!(found["complete"], false, "{search:?}");
        let skipped = found["unreadable_chats"].as_array().unwrap();
        assert_eq!(skipped.len(), 1, "{search:?}");
        assert_eq!(skipped[0]["chat"], "t3:bad");
        assert_eq!(skipped[0]["title"], "Otters");
        let plain = lab.plain(search)?;
        assert!(plain.contains("incomplete, see below"), "{plain}");
        assert!(plain.contains("t3:bad  \"Otters\""), "{plain}");
    }
    let counted = lab.ask(&["search", "harbour", "--by-chat"])?;
    assert_eq!(counted["message_count"], 2);
    assert_eq!(counted["unreadable_chats"][0]["chat"], "t3:bad");

    let first = lab.ask(&["search", "harbour", "--limit", "1"])?;
    assert_eq!(refs(&first), ["t3:new.N1"]);
    assert_eq!(first["unreadable_chats"][0]["chat"], "t3:bad");
    let next = first["next_cursor"].as_str().unwrap();
    let second = lab.ask(&["search", "harbour", "--limit", "1", "--cursor", next])?;
    assert_eq!(refs(&second), ["t3:old.N1"]);
    assert!(second["unreadable_chats"].is_null());

    let words = ["search", "--words", "harbour", "--limit", "1"];
    let first = lab.ask(&words)?;
    assert_eq!(first["unreadable_chats"][0]["chat"], "t3:bad");
    let next = first["next_cursor"].as_str().unwrap();
    let second = lab.ask(&[&words[..], &["--cursor", next]].concat())?;
    assert_eq!(refs(&second), ["t3:old.N1"]);
    assert!(second["unreadable_chats"].is_null());

    // Without the index a search has to open every chat, so only this one can miss the damage.
    let elsewhere = lab.run_on(&lab.db(), &["search", "map", "--json"])?;
    let elsewhere: Value = serde_json::from_slice(&elsewhere.stdout)?;
    assert_eq!(refs(&elsewhere), ["t3:old.N1"]);
    assert_eq!(elsewhere["complete"], true);
    assert!(elsewhere["unreadable_chats"].is_null());
    assert!(lab.error(&["read", "t3:bad"])?.contains("cannot read"));
    Ok(())
}

#[test]
fn matches_before_the_damage_in_a_chat_are_still_shown() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Paint a harbour")?;
    lab.agent("one", 20, &"a long story about a harbour ".repeat(30_000))?;
    lab.save()?;
    let db = Connection::open(lab.db())?;
    db.execute_batch("DROP TRIGGER blocks_update")?;
    assert_eq!(
        db.execute("UPDATE blocks SET body=x'00' WHERE seq=1", [])?,
        1
    );
    drop(db);
    let found = lab.ask(&["search", "harbour"])?;
    assert_eq!(refs(&found), ["t3:one.N1"]);
    assert_eq!(found["complete"], false);
    assert_eq!(found["unreadable_chats"][0]["chat"], "t3:one");
    Ok(())
}

#[test]
fn a_search_for_words_says_how_to_rebuild_an_index_that_cannot_be_read() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    lab.save()?;
    let folder = tempfile::tempdir()?;
    let broken = lab.without_index(folder.path())?;
    let out = lab.run_on(&broken, &["search", "--words", "map"])?;
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    let text = String::from_utf8(out.stderr)?;
    assert!(text.contains("logtrim rebuild-index"), "{text}");
    Ok(())
}

fn mcp(lab: &Lab, lines: &[Value]) -> Result<BTreeMap<String, Value>> {
    let mut server = {
        let _starting = WRITING.write().unwrap_or_else(|e| e.into_inner());
        Command::new(env!("CARGO_BIN_EXE_yapstash"))
            .arg("--home")
            .arg(lab.home())
            .arg("--db")
            .arg(lab.db())
            .arg("mcp")
            .env("HOME", lab.dir.path().join("nobody"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?
    };
    let mut input = server.stdin.take().unwrap();
    for line in lines {
        writeln!(input, "{line}")?;
    }
    drop(input);
    let out = server.wait_with_output()?;
    assert!(out.status.success());
    let answers = std::str::from_utf8(&out.stdout)?.lines();
    let answers = answers.map(|line| -> Result<_> {
        let answer: Value = serde_json::from_str(line)?;
        Ok((answer["id"].to_string(), answer))
    });
    answers.collect()
}

#[test]
fn mcp_tools_give_what_the_commands_print() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    lab.agent("one", 11, "Drawn")?;
    lab.save()?;
    let call = |id: i64, name: &str, args: Value| {
        json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": name, "arguments": { "args": args } } })
    };
    let out = mcp(
        &lab,
        &[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {} } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            call(3, "search", json!(["map", "--who", "human"])),
            call(4, "read", json!(["t3:one.N1", "--after", "1"])),
            call(5, "read", json!(["t3:nobody"])),
            call(6, "search", json!(["map", "--db=/etc/passwd"])),
            call(7, "search", json!(["--", "--db"])),
            call(8, "mcp", json!([])),
            call(9, "search", json!("map")),
            json!({ "jsonrpc": "2.0", "id": 10, "method": "resources/list" }),
        ],
    )?;
    assert_eq!(out.len(), 10, "a notification has no answer");
    assert_eq!(out["1"]["result"]["protocolVersion"], "2025-06-18");
    let tools = out["2"]["result"]["tools"].as_array().unwrap();
    let names: Vec<_> = tools.iter().map(|tool| &tool["name"]).collect();
    assert_eq!(names, ["search", "read"]);
    let help = tools[0]["description"].as_str().unwrap();
    assert!(help.contains("--by-chat"));
    let text = |id: &str| {
        let text = &out[id]["result"]["content"][0]["text"];
        text.as_str().unwrap().to_owned()
    };
    assert_eq!(text("3"), lab.plain(&["search", "map", "--who", "human"])?);
    assert_eq!(
        text("4"),
        lab.plain(&["read", "t3:one.N1", "--after", "1"])?
    );
    assert!(text("4").contains("Drawn"));
    assert_eq!(out["3"]["result"]["isError"], false);
    assert_eq!(out["5"]["result"]["isError"], true);
    assert_eq!(
        text("5").as_bytes(),
        lab.run(&["read", "t3:nobody"])?.stderr
    );
    assert_eq!(out["7"]["result"]["isError"], false);
    for id in ["6", "8", "9"] {
        assert_eq!(out[id]["error"]["code"], -32602, "{}", out[id]);
    }
    assert_eq!(out["10"]["error"]["code"], -32601);
    Ok(())
}

#[test]
fn mcp_also_serves_clients_without_a_handshake() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("one", 10, "Draw a map")?;
    lab.save()?;
    let ask = |id: i64, method: &str, version: &str, mut params: Value| {
        params["_meta"] = json!({ "io.modelcontextprotocol/protocolVersion": version });
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
    };
    let search = json!({ "name": "search", "arguments": { "args": ["map"] } });
    let out = mcp(
        &lab,
        &[
            ask(1, "server/discover", "2026-07-28", json!({})),
            ask(2, "tools/list", "2026-07-28", json!({})),
            ask(3, "tools/call", "2026-07-28", search.clone()),
            ask(4, "tools/call", "2099-01-01", search),
        ],
    )?;
    let versions = json!(["2026-07-28"]);
    assert_eq!(out["1"]["result"]["supportedVersions"], versions);
    for id in ["1", "2", "3"] {
        assert_eq!(out[id]["result"]["resultType"], "complete");
    }
    assert_eq!(out["3"]["result"]["isError"], false);
    assert_eq!(out["4"]["error"]["code"], -32022);
    assert_eq!(out["4"]["error"]["data"]["supported"], versions);
    Ok(())
}

#[test]
fn later_pages_have_messages_from_a_clock_that_was_ahead() -> Result<()> {
    let lab = Lab::new()?;
    let future = 4_102_444_800 - START;
    lab.human("ahead", future, "map 1")?;
    lab.human("ahead", future, "map 2")?;
    lab.human("right", 1, "map 3")?;
    lab.save()?;
    let mut found = vec![];
    let mut page = None::<String>;
    for _ in 0..5 {
        let mut args = vec!["search", "map", "--limit", "1"];
        args.extend(page.iter().flat_map(|token| ["--cursor", token]));
        let out = lab.ask(&args)?;
        found.extend(refs(&out));
        page = out["next_cursor"].as_str().map(str::to_owned);
        if page.is_none() {
            break;
        }
    }
    assert_eq!(found, ["t3:ahead.N1", "t3:ahead.N2", "t3:right.N1"]);
    Ok(())
}

#[test]
fn git_filters_find_saved_threads_without_matching_transcript_words() -> Result<()> {
    let lab = Lab::new()?;
    lab.thread("river", "native")?;
    lab.in_thread("river", 10, "user", "Draw a map")?;
    lab.human("other", 20, "Draw a map")?;
    let link = "https://github.com/acme/atlas/pull/42";
    let data = json!({"branch": "fix/Atlas", "pullRequests": [{"url": link}]});
    lab.t3()?.execute(
        "UPDATE orchestration_v2_projection_threads SET payload_json=? WHERE thread_id = 'river'",
        [data.to_string()],
    )?;
    lab.save_live(&["river"])?;
    let titles = ["search", "--pr", "ACME/Atlas#42", "--titles"];
    assert!(lab.refs(&titles)?.is_empty());
    lab.gone(App::T3, "river")?;
    assert_eq!(lab.refs(&titles)?, ["t3:river"]);
    assert_eq!(
        lab.refs(&[
            "search",
            "--words",
            "draw",
            "--pr",
            link,
            "--branch",
            "fix/Atlas"
        ])?,
        ["t3:river.N10"]
    );
    assert_eq!(
        lab.refs(&["search", "--branch", "fix/Atlas"])?,
        ["t3:river.N10"]
    );
    assert_eq!(
        lab.refs(&["search", "--pr", link, "draw"])?,
        ["t3:river.N10"]
    );
    assert!(lab.refs(&["search", "--branch", "fix/atlas"])?.is_empty());
    assert!(lab
        .refs(&["search", "--branch", "fix/Atlas", "--pr", "acme/atlas#4"])?
        .is_empty());
    assert!(lab.refs(&["search", "--pr", link, "Atlas"])?.is_empty());
    assert!(!lab
        .run(&["search", "--pr", "acme/atlas#0"])?
        .status
        .success());
    let title = lab.ask(&titles)?;
    let read = lab.ask(&["read", "t3:river", "--count"])?;
    for row in [&title["results"][0], &read["chats"][0]] {
        assert_eq!(row["branch"], "fix/Atlas");
        assert_eq!(row["pull_requests"], json!([link]));
    }
    let plain = lab.plain(&titles)?;
    assert!(plain.contains("fix/Atlas") && plain.contains(link));
    let response = mcp(
        &lab,
        &[json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"},
        "name":"search","arguments":{"args": &titles[1..]}}})],
    )?;
    assert_eq!(response["1"]["result"]["content"][0]["text"], plain);
    Ok(())
}

#[test]
fn a_damaged_unsaved_log_is_ignored() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("good", 10, "Draw a river")?;
    lab.save()?;
    let folder = lab.home().join(".claude/projects/-code");
    fs::create_dir_all(&folder)?;
    let packed = zstd::encode_all(&b"Draw a river"[..], 3)?;
    fs::write(folder.join("bad.jsonl.zst"), &packed[..packed.len() / 2])?;
    for args in [&["search", "river"][..], &["read", "good"]] {
        let found = lab.ask(args)?;
        assert_eq!(found["returned"], 1, "{found}");
        assert_eq!(found["saved_only"], true, "{found}");
        assert_eq!(found["not_read"], json!([]));
    }
    Ok(())
}

#[test]
fn what_was_saved_survives_damage_to_the_original() -> Result<()> {
    let lab = Lab::new()?;
    lab.human("good", 10, "Draw a river")?;
    lab.human("bad", 20, "Another river")?;
    lab.save()?;
    fs::write(lab.home().join(".t3/userdata/statev2.sqlite"), "damaged")?;
    let found = lab.ask(&["search", "river"])?;
    assert_eq!(found["returned"], 2, "{found}");
    assert_eq!(found["complete"], true, "{found}");
    assert_eq!(lab.ask(&["read", "bad"])?["returned"], 1);
    Ok(())
}
