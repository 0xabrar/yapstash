use super::*;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::fs::File;
use std::{
    cell::{Cell, RefCell},
    fs,
    io::Write,
    panic::{catch_unwind, AssertUnwindSafe},
    path::PathBuf,
    rc::Rc,
};
use store::Entry;

const HOUR: i64 = 60 * 60 * 1000;
const DAY: i64 = 24 * HOUR;
const START_OF_2026_12_01: i64 = 1_796_083_200_000;
const PID_THAT_CANNOT_EXIST: u32 = u32::MAX;
const FINISHED: i64 = START_OF_2026_12_01 + 11 * HOUR;
const DUE: i64 = FINISHED + 30 * DAY;

const CLAUDE: &str = "c1000000-0000-4000-8000-000000000001";
const CODEX: &str = "01a00000-0000-7000-8000-000000000001";

struct World {
    dir: tempfile::TempDir,
    t3: Connection,
    codex: Connection,
    opencode: Connection,
}

fn date(second: i64) -> String {
    format!("2026-12-01T10:{:02}:{:02}Z", second / 60, second % 60)
}

fn with(mut data: Value, more: Value) -> Value {
    for (key, value) in more.as_object().into_iter().flatten() {
        data[key] = value.clone();
    }
    data
}

impl World {
    fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let open = |path: &str| -> Result<Connection> {
            let path = dir.path().join("home").join(path);
            fs::create_dir_all(path.parent().unwrap())?;
            Ok(Connection::open(path)?)
        };
        let t3 = open(".t3/userdata/statev2.sqlite")?;
        t3.execute_batch(
            "CREATE TABLE projection_projects (project_id TEXT PRIMARY KEY, title TEXT NOT NULL);
             CREATE TABLE orchestration_command_receipts (command_id TEXT PRIMARY KEY, aggregate_kind TEXT,
                aggregate_id TEXT, command_type TEXT, accepted_at TEXT, status TEXT);
             CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY,
                project_id TEXT, title TEXT, archived_at TEXT, deleted_at TEXT, payload_json TEXT,
                default_provider TEXT);
             CREATE TABLE orchestration_v2_projection_run_attempts (
                attempt_id TEXT PRIMARY KEY, thread_id TEXT, provider TEXT, payload_json TEXT);
             CREATE TABLE orchestration_v2_projection_provider_threads (
                provider_thread_id TEXT PRIMARY KEY, thread_id TEXT, payload_json TEXT,
                driver TEXT, status TEXT);
             CREATE TABLE orchestration_v2_projection_messages (message_id TEXT PRIMARY KEY,
                thread_id TEXT, role TEXT, created_at TEXT, updated_at TEXT, payload_json TEXT, run_id TEXT);
             CREATE TABLE orchestration_v2_projection_turn_items (turn_item_id TEXT PRIMARY KEY,
                thread_id TEXT, provider_thread_id TEXT, ordinal INTEGER, type TEXT, status TEXT,
                updated_at TEXT, payload_json TEXT, run_id TEXT);
             CREATE TABLE orchestration_v2_projection_runtime_requests (
                runtime_request_id TEXT PRIMARY KEY, thread_id TEXT, payload_json TEXT);
             CREATE TABLE orchestration_v2_projection_runs (thread_id TEXT, status TEXT,
                run_id TEXT, payload_json TEXT);
             CREATE TABLE orchestration_v2_projection_subagents (thread_id TEXT,
                child_thread_id TEXT, status TEXT, completion_delivery_state TEXT);
             CREATE TABLE orchestration_v2_projection_context_transfers (source_thread_id TEXT,
                target_thread_id TEXT, type TEXT);
             CREATE TABLE scheduled_tasks (thread_id TEXT, enabled INTEGER, thread_mode TEXT);",
        )?;
        let codex = open(".codex/state_5.sqlite")?;
        codex.execute_batch(
            "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, name TEXT,
                archived INTEGER, archived_at INTEGER, is_pinned INTEGER DEFAULT 0)",
        )?;
        let opencode = open(".local/share/opencode/opencode.db")?;
        for table in ["session_v2", "session"] {
            opencode.execute_batch(&format!(
                "CREATE TABLE {table} (id TEXT PRIMARY KEY, parent_id TEXT, title TEXT,
                    directory TEXT, model TEXT, time_archived INTEGER,
                    tokens_input INTEGER DEFAULT 0, tokens_output INTEGER DEFAULT 0,
                    tokens_reasoning INTEGER DEFAULT 0, tokens_cache_read INTEGER DEFAULT 0,
                    tokens_cache_write INTEGER DEFAULT 0);"
            ))?;
        }
        opencode.execute_batch(
            "CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
                seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);
             CREATE TABLE session_part (message_id TEXT, session_id TEXT, ordinal INTEGER,
                type TEXT, time_created INTEGER, time_updated INTEGER, data TEXT,
                PRIMARY KEY (message_id, ordinal));
             CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER,
                time_updated INTEGER, data TEXT);
             CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT,
                time_created INTEGER, time_updated INTEGER, data TEXT);",
        )?;
        let world = Self {
            dir,
            t3,
            codex,
            opencode,
        };
        fs::write(world.home().join(".logtrim-test"), "")?;
        world.thread("open", None, json!({ "settledOverride": null }))?;
        world.claude_log("stays", &["Claude stays"])?;
        world.codex_log(&CODEX.replace("01a", "01f"), &["Codex stays"], false)?;
        world.session("ses_stays", None, &["OpenCode stays"])?;
        Ok(world)
    }

    fn add_family(&self) -> Result<()> {
        self.thread("main", None, json!({}))?;
        self.ran("main", "claudeAgent", CLAUDE)?;
        self.claude_log(CLAUDE, &["Only the log of main has this"])?;
        self.record("1", CLAUDE, json!({ "isArchived": false }))?;
        let beside = self.project().join(CLAUDE);
        fs::create_dir_all(beside.join("subagents"))?;
        fs::create_dir_all(beside.join("tool-results"))?;
        fs::write(beside.join("tool-results/a.txt"), "Output")?;
        let agent = claude_lines(&["Said by the subagent"]);
        fs::write(beside.join("subagents/agent-a1.jsonl"), agent)?;

        self.thread("codex-delegate", Some("main"), json!({}))?;
        self.ran("codex-delegate", "codex", CODEX)?;
        self.codex_log(CODEX, &["Said in the delegate"], false)?;
        self.thread("opencode-delegate", Some("main"), json!({}))?;
        self.ran("opencode-delegate", "opencode", "ses_1")?;
        self.session("ses_1", None, &["Said in the session"])?;
        self.session("ses_2", Some("ses_1"), &["Said in its child"])
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn project(&self) -> PathBuf {
        self.home().join(".claude/projects/-code")
    }

    fn thread(&self, id: &str, parent: Option<&str>, more: Value) -> Result<()> {
        let thread = json!({
            "modelSelection": { "instanceId": "codex", "model": "gpt" },
            "lineage": { "parentThreadId": parent,
                         "relationshipToParent": parent.map(|_| "subagent") },
            "settledOverride": "settled", "settledAt": "2026-12-01T11:00:00.000Z",
        });
        self.t3.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (?1, 'p', ?1, ?2, NULL, ?3, ?4)",
            (
                id,
                more["archivedAt"].as_str(),
                with(thread, more.clone()).to_string(),
                more["provider"].as_str().unwrap_or("codex"),
            ),
        )?;
        self.say_in_t3(id, 1, &format!("Asked in {id}"))
    }

    fn set(&self, thread: &str, more: Value) -> Result<()> {
        self.t3.execute(
            "UPDATE orchestration_v2_projection_threads
             SET payload_json = json_patch(payload_json, ?2) WHERE thread_id = ?1",
            (thread, more.to_string()),
        )?;
        Ok(())
    }

    fn say_in_t3(&self, thread: &str, second: i64, text: &str) -> Result<()> {
        let message = json!({ "text": text, "createdBy": "user" }).to_string();
        self.t3.execute(
            "INSERT INTO orchestration_v2_projection_messages
             VALUES (?1 || ' ' || ?2, ?1, 'user', ?3, ?3, ?4, NULL)",
            (thread, second, date(second), message),
        )?;
        Ok(())
    }

    fn ran(&self, thread: &str, driver: &str, log: &str) -> Result<()> {
        let native = json!({ "createdAt": date(0), "nativeThreadRef":
            { "driver": driver, "nativeId": log, "strength": "strong" } });
        self.t3.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads
             VALUES (?1 || ?2, ?1, ?3, ?4, 'idle')",
            (thread, log, native.to_string(), driver),
        )?;
        Ok(())
    }

    fn claude_log(&self, id: &str, texts: &[&str]) -> Result<PathBuf> {
        fs::create_dir_all(self.project())?;
        let path = self.project().join(format!("{id}.jsonl"));
        fs::write(&path, claude_lines(texts))?;
        Ok(path)
    }

    fn record(&self, name: &str, session: &str, more: Value) -> Result<PathBuf> {
        let folder = self.home().join(".config/Claude/claude-code-sessions/a/b");
        fs::create_dir_all(&folder)?;
        let path = folder.join(format!("local_{name}.json"));
        let record = with(json!({ "cliSessionId": session }), more);
        fs::write(&path, record.to_string())?;
        Ok(path)
    }

    fn codex_child(&self, id: &str, parent: &str, archived: bool) -> Result<()> {
        let log = self.codex_log(id, &["Looked"], archived)?;
        let text = fs::read_to_string(&log)?;
        let meta = format!(r#""parent_thread_id":"{parent}","id":"{id}""#);
        let text = text.replacen(&format!(r#""id":"{id}""#), &meta, 1);
        assert!(text.contains(&meta));
        Ok(fs::write(&log, text)?)
    }

    fn codex_log(&self, id: &str, texts: &[&str], archived: bool) -> Result<PathBuf> {
        let folder = match archived {
            true => ".codex/archived_sessions",
            false => ".codex/sessions/2026/12/01",
        };
        let folder = self.home().join(folder);
        fs::create_dir_all(&folder)?;
        let path = folder.join(format!("rollout-2026-12-01T10-00-00-{id}.jsonl"));
        let mut log = format!(
            "{}\n",
            json!({ "type": "session_meta", "timestamp": date(0), "payload": { "id": id } })
        );
        for (n, text) in texts.iter().enumerate() {
            let message = json!({ "type": "message", "role": "assistant",
                                  "content": [{ "type": "output_text", "text": text }] });
            let time = date(n as i64 + 2);
            let line = json!({ "type": "response_item", "timestamp": time, "payload": message });
            log += &format!("{line}\n");
        }
        fs::write(&path, log)?;
        self.codex.execute(
            "INSERT OR REPLACE INTO threads VALUES (?1, ?2, NULL, ?3, ?4, 0)",
            (
                id,
                path.to_str(),
                archived,
                archived.then_some(FINISHED / 1000),
            ),
        )?;
        Ok(path)
    }

    fn session(&self, id: &str, parent: Option<&str>, texts: &[&str]) -> Result<()> {
        let model = r#"{"id":"ember","providerID":"go"}"#;
        self.opencode.execute(
            "INSERT INTO session_v2 VALUES (?1, ?2, ?1, '/work', ?3, NULL, 10, 4, 3, 500, 7)",
            (id, parent, model),
        )?;
        for (n, text) in texts.iter().enumerate() {
            self.opencode.execute(
                "INSERT INTO session_message VALUES (?1 || ?2, ?1, 'user', ?2, ?3, ?3, ?4)",
                (
                    id,
                    n as i64,
                    FINISHED - HOUR + n as i64,
                    json!({ "text": text }).to_string(),
                ),
            )?;
        }
        Ok(())
    }

    fn db(&self) -> PathBuf {
        self.dir.path().join("chats.db")
    }

    fn clean(&self, now: i64) -> Result<Cleaned> {
        self.clean_with(now, delete::open(&self.home()))
    }

    fn clean_with(&self, now: i64, deleters: Vec<Box<dyn Deleter>>) -> Result<Cleaned> {
        let mut db = Writer::open(&self.db())?;
        let (saved, done) = run_with(
            &self.home(),
            &mut db,
            now,
            None,
            &[],
            deleters,
            &combined_config(),
        )?;
        assert!(saved.failed.is_empty(), "{saved:?}");
        Ok(done)
    }

    fn retry_changed(&self, now: i64) -> Result<Cleaned> {
        let (saved, done) = run(&self.home(), &mut Writer::open(&self.db())?, now, None)?;
        assert!(
            saved
                .failed
                .iter()
                .any(|e| e.contains("provider changed") || e.contains("log history disagrees")),
            "{saved:?}"
        );
        assert!(done.deleted.is_empty(), "{done:?}");
        Ok(done)
    }

    fn save(&self) -> Result<()> {
        let stores = extract::open(&self.home())?;
        save::run(&mut Writer::open(&self.db())?, &stores, FINISHED)?;
        Ok(())
    }

    fn originals(&self) -> Result<BTreeSet<String>> {
        let there = list_readable(&extract::open(&self.home())?);
        Ok(there.keys().map(|id| id.to_string()).collect())
    }

    fn files(&self) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
        fn add(folder: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) -> Result<()> {
            for file in fs::read_dir(folder)? {
                let path = file?.path();
                match path.is_dir() {
                    true => add(&path, files)?,
                    false => drop(files.insert(path.clone(), fs::read(&path)?)),
                }
            }
            Ok(())
        }
        let mut files = BTreeMap::new();
        add(&self.home(), &mut files)?;
        Ok(files)
    }

    fn saved(&self) -> Result<BTreeMap<String, (bool, Vec<Entry>)>> {
        let db = Reader::open(&self.db())?;
        let mut all = BTreeMap::new();
        for chat in db.chats()? {
            let sources = db.sources_of(chat.id)?;
            for source in &sources {
                let gone = source.gone_at.is_some();
                assert!(gone || chat.deleted_at.is_none(), "{source:?}");
            }
            let names: Vec<_> = sources.iter().map(|s| s.id.to_string()).collect();
            let mut entries = vec![];
            db.scan(chat.id, &Filter::default(), |entry| {
                entries.push(entry);
                Ok(true)
            })?;
            all.insert(names.join(" "), (chat.deleted_at.is_some(), entries));
        }
        Ok(all)
    }
}

fn claude_lines(texts: &[&str]) -> String {
    let lines = texts.iter().enumerate().map(|(n, text)| {
        let time = date(n as i64 + 2);
        let line = json!({ "type": "user", "timestamp": time, "message": { "content": text } });
        format!("{line}\n")
    });
    lines.collect()
}

fn append(path: &Path, text: &str) -> Result<()> {
    let mut file = fs::File::options().append(true).open(path)?;
    Ok(file.write_all(text.as_bytes())?)
}

fn claude_line_at(time: &str, text: &str) -> String {
    let message = json!({ "content": text });
    format!(
        "{}\n",
        json!({ "type": "user", "timestamp": time, "message": message })
    )
}

const FAMILY: [&str; 8] = [
    "claude:agent-a1@c1000000-0000-4000-8000-000000000001",
    "claude:c1000000-0000-4000-8000-000000000001",
    "codex:01a00000-0000-7000-8000-000000000001",
    "opencode:ses_1",
    "opencode:ses_2",
    "t3:codex-delegate",
    "t3:main",
    "t3:opencode-delegate",
];

#[test]
fn a_thread_purged_after_listing_keeps_its_saved_messages() -> Result<()> {
    struct PurgeAfterListing {
        t3: Box<dyn Originals>,
        db: Connection,
    }

    impl Originals for PurgeAfterListing {
        fn store(&self) -> App {
            App::T3
        }

        fn list(&self) -> Result<Vec<Found>> {
            let found = self.t3.list()?;
            self.db.execute_batch(
                "UPDATE orchestration_v2_projection_threads SET deleted_at = '2026-12-02T00:00:00Z'
                 WHERE thread_id = 'main' AND deleted_at IS NULL;
                 DELETE FROM orchestration_v2_projection_messages WHERE thread_id = 'main';
                 DELETE FROM orchestration_v2_projection_provider_threads WHERE thread_id = 'main';",
            )?;
            Ok(found)
        }

        fn read(&self, original: &Found, cursor: Option<&str>) -> Result<extract::Reading> {
            self.t3.read(original, cursor)
        }

        fn is_gone(&self, original: &Found) -> Result<bool> {
            self.t3.is_gone(original)
        }
    }

    for paired in [false, true] {
        let world = World::new()?;
        world.thread("main", None, json!({}))?;
        world.say_in_t3("main", 2, "Only T3 has this message")?;
        let chat = if paired {
            world.ran("main", "claudeAgent", CLAUDE)?;
            world.claude_log(CLAUDE, &["Asked in main"])?;
            format!("claude:{CLAUDE} t3:main")
        } else {
            "t3:main".into()
        };
        world.save()?;
        let before = world.saved()?;
        let entries = &before[&chat].1;
        assert!(entries.iter().any(|e| e.text == "Only T3 has this message"));

        let mut stores = extract::open(&world.home())?;
        let index = stores.iter().position(|s| s.store() == App::T3).unwrap();
        let t3 = stores.remove(index);
        stores.push(Box::new(PurgeAfterListing {
            t3,
            db: Connection::open(world.t3.path().unwrap())?,
        }));
        let saved = save::run(&mut Writer::open(&world.db())?, &stores, DUE)?;
        assert_eq!(&world.saved()?[&chat].1, entries);
        assert_eq!(saved.failed.len(), 1, "{saved:?}");
        assert!(saved.failed[0].contains("the thread is gone"));
        let stores = extract::open(&world.home())?;
        let retry = save::run(&mut Writer::open(&world.db())?, &stores, DUE + 1)?;
        assert!(retry.failed.is_empty(), "{retry:?}");
        assert_eq!(&world.saved()?[&chat].1, entries);
        let db = Reader::open(&world.db())?;
        assert!(db.source(&"t3:main".parse()?)?.unwrap().gone_at.is_some());
    }
    Ok(())
}

#[test]
fn conflicting_launch_sessions_keep_an_unclaimed_claude_log() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    let provider = format!("main{CLAUDE}");
    let launch = json!({
        "origin":"provider_native", "childThreadId":"thread:subagent:worker",
        "nativeItemRef":{"driver":"claudeAgent","nativeId":"a1"}, "result":null
    });
    world.t3.execute(
        "INSERT INTO orchestration_v2_projection_turn_items VALUES
         ('launch','main',?1,9,'subagent','completed',?2,?3,'first')",
        (&provider, date(9), launch.to_string()),
    )?;
    for session in [CLAUDE, "different"] {
        let data = json!({"runId":"first", "providerThreadId":provider, "nativeThreadId":session});
        world.t3.execute(
            "INSERT INTO orchestration_v2_projection_run_attempts VALUES (?1,'main','claudeAgent',?2)",
            (session, data.to_string()),
        )?;
    }
    let all = world.originals()?;
    let done = world.clean(DUE)?;
    assert!(done.kept.contains_key(&Keep::Unknown), "{done:?}");
    assert_eq!(world.originals()?, all);
    assert!(world
        .project()
        .join(CLAUDE)
        .join("subagents/agent-a1.jsonl")
        .is_file());
    Ok(())
}

#[test]
fn a_finished_chat_goes_with_all_it_started_and_nothing_else_does() -> Result<()> {
    let world = World::new()?;
    let others = (world.originals()?, world.files()?);
    world.add_family()?;
    let all = world.originals()?;
    world.save()?;
    let before = world.saved()?;

    let done = world.clean(DUE - 1)?;
    assert!(done.deleted.is_empty());
    assert_eq!(done.kept[&Keep::Waiting], 5);
    assert_eq!(world.originals()?, all);

    let done = world.clean(DUE)?;
    let [family] = &done.deleted[..] else {
        panic!("{done:?}")
    };
    assert_eq!((family.chats, family.finished), (5, FINISHED));
    assert!(family.in_files > 0 && family.in_databases > 0);
    assert!(done.failed.is_empty(), "{:?}", done.failed);
    assert_eq!(world.originals()?, others.0);
    assert_eq!(all.len() - others.0.len(), FAMILY.len());
    let mut files = world.files()?;
    let is_database = |path: &Path| {
        let name = path.file_name().unwrap().to_str().unwrap();
        name.contains(".sqlite") || name.contains(".db")
    };
    files.retain(|path, _| !is_database(path));
    let mut expected = others.1;
    expected.retain(|path, _| !is_database(path));
    assert_eq!(files, expected);
    assert!(!world.project().join(CLAUDE).exists());
    for (db, table, column) in [
        (
            &world.t3,
            "orchestration_v2_projection_messages",
            "thread_id",
        ),
        (
            &world.t3,
            "orchestration_v2_projection_provider_threads",
            "thread_id",
        ),
        (&world.codex, "threads", "id"),
        (&world.opencode, "session_message", "session_id"),
    ] {
        let sql = format!("SELECT count(DISTINCT {column}) FROM {table}");
        let left: i64 = db.query_row(&sql, [], |r| r.get(0))?;
        assert_eq!(
            left,
            (!table.ends_with("provider_threads")) as i64,
            "{table}"
        );
    }

    let after = world.saved()?;
    for (name, (_, entries)) in &before {
        let (deleted, now) = &after[name];
        assert_eq!(now, entries, "{name}");
        assert_eq!(
            *deleted,
            FAMILY.contains(&name.split(' ').next().unwrap()),
            "{name}"
        );
    }
    let db = Reader::open(&world.db())?;
    for id in FAMILY {
        let source = db.source(&id.parse()?)?.unwrap();
        assert_eq!((source.checked_at, source.gone_at), (Some(DUE), Some(DUE)));
        let chat = db.chat(source.chat)?.unwrap();
        assert_eq!(chat.deleted_at, Some(DUE));
        let locked = Writer::open(&world.db())?.save(&Save {
            chat: Some(chat.id),
            details: &chat.details,
            originals: &[],
            text: Text::Append(&[]),
            active: Default::default(),
        });
        assert!(locked.is_err(), "{id}");
    }
    let again = world.clean(DUE + DAY)?;
    assert_eq!((again.deleted.len(), again.before), (0, 5));
    assert_eq!(world.saved()?, after);
    Ok(())
}

#[test]
fn a_report_counts_all_copies_of_the_selected_codex_log() -> Result<()> {
    let world = World::new()?;
    let active = world.codex_log(CODEX, &["first"], false)?;
    let archived = world.codex_log(CODEX, &["first"], true)?;
    let compressed = archived.with_extension("jsonl.zst");
    fs::write(&compressed, zstd::encode_all(File::open(&archived)?, 1)?)?;
    fs::write(
        archived.with_file_name(format!("other-{CODEX}.jsonl")),
        "ignore",
    )?;
    world.save()?;
    let db = Reader::open(&world.db())?;
    let only = [SourceId::new(App::Codex, CODEX)];
    let size = || -> Result<u64> {
        let done = report_only(
            &world.home(),
            &db,
            FINISHED,
            None,
            &only,
            &combined_config(),
        )?;
        assert_eq!(done.stays.len(), 1);
        Ok(done.stays[0].1.in_files)
    };
    let plain = active.metadata()?.len() + archived.metadata()?.len();
    assert_eq!(size()?, plain + compressed.metadata()?.len());
    fs::remove_file(compressed)?;
    assert_eq!(size()?, plain);
    Ok(())
}

#[test]
fn the_report_says_the_same_and_changes_nothing() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    world.record("1", CLAUDE, json!({ "isArchived": true }))?;
    world.save()?;
    fs::remove_file(world.home().join(".logtrim-test"))?;
    let before = (world.files()?, fs::read(world.db())?);
    let report = report(&world.home(), &Reader::open(&world.db())?, DUE, None)?;
    assert_eq!((world.files()?, fs::read(world.db())?), before);
    fs::write(world.home().join(".logtrim-test"), "")?;

    let done = world.clean(DUE)?;
    let sizes = |done: &Cleaned| -> Vec<_> {
        let all = done.deleted.iter();
        all.map(|d| (d.chat.id, d.chats, d.finished, d.in_files, d.in_databases))
            .collect()
    };
    assert_eq!(sizes(&report), sizes(&done));
    assert_eq!((report.kept, report.archived), (done.kept, done.archived));
    Ok(())
}

#[test]
fn what_is_held_stays_with_its_whole_family() -> Result<()> {
    type Change = fn(&World) -> Result<()>;
    let cases: &[(&str, Keep, Change)] = &[
        ("a reopened thread", Keep::OpenInT3, |w| {
            w.set("main", json!({ "unsettledAt": "2026-12-01T12:00:00.000Z" }))
        }),
        ("a delegate that was reopened", Keep::OpenInT3, |w| {
            w.set("codex-delegate", json!({ "settledOverride": "active" }))
        }),
        ("an import nobody opened", Keep::OpenInT3, |w| {
            w.set("main", json!({ "historyOrigin": "v1_import" }))
        }),
        ("a pinned thread", Keep::Pinned, |w| {
            w.set("main", json!({ "pinnedAt": "2026-12-01T10:00:00.000Z" }))
        }),
        ("a chat pinned in Codex", Keep::Pinned, |w| {
            let sql = "UPDATE threads SET is_pinned = 1 WHERE id = ?1";
            w.codex.execute(sql, [CODEX])?;
            Ok(())
        }),
        ("a snoozed thread", Keep::Snoozed, |w| {
            w.set(
                "main",
                json!({ "snoozedUntil": "2026-12-02T10:00:00.000Z" }),
            )
        }),
        ("an open pull request", Keep::OpenPullRequest, |w| {
            let open = json!([{ "url": "u", "snapshot": { "state": "open" } }]);
            w.set("main", json!({ "pullRequests": open }))
        }),
        (
            "a pull request T3 hasn't looked at",
            Keep::OpenPullRequest,
            |w| w.set("main", json!({ "pullRequests": [{ "url": "u" }] })),
        ),
        (
            "one that is open in another thread",
            Keep::OpenPullRequest,
            |w| {
                let open = json!([{ "url": "u", "snapshot": { "state": "open" } }]);
                w.set("open", json!({ "pullRequests": open }))?;
                w.set(
                    "codex-delegate",
                    json!({ "branchPullRequest": { "url": "u" } }),
                )
            },
        ),
        (
            "one that is only named, and listed by no thread",
            Keep::OpenPullRequest,
            |w| w.set("main", json!({ "linkedPullRequest": { "url": "u" } })),
        ),
        ("a run", Keep::Running, |w| {
            let sql = "INSERT INTO orchestration_v2_projection_runs (thread_id, status) VALUES ('main', 'waiting')";
            Ok(w.t3.execute_batch(sql)?)
        }),
        ("a delegate's run", Keep::Running, |w| {
            let sql = "INSERT INTO orchestration_v2_projection_runs (thread_id, status)
                       VALUES ('opencode-delegate', 'running')";
            Ok(w.t3.execute_batch(sql)?)
        }),
        ("a report that wasn't handed in", Keep::Running, |w| {
            let sql = "INSERT INTO orchestration_v2_projection_subagents
                       VALUES ('main', 'x', 'completed', 'pending')";
            Ok(w.t3.execute_batch(sql)?)
        }),
        ("a task in the background", Keep::Running, |w| {
            let sql = "UPDATE orchestration_v2_projection_provider_threads
                       SET payload_json = json_set(payload_json, '$.pendingBackgroundTasks',
                           json('[1]')) WHERE thread_id = 'main'";
            Ok(w.t3.execute_batch(sql)?)
        }),
        ("a schedule", Keep::Scheduled, |w| {
            let sql = "INSERT INTO scheduled_tasks VALUES ('main', 1, 'existing')";
            Ok(w.t3.execute_batch(sql)?)
        }),
        ("a log T3 isn't sure about", Keep::UnclearLog, |w| {
            let sql = "UPDATE orchestration_v2_projection_provider_threads
                       SET payload_json = json_set(payload_json, '$.nativeThreadRef.strength',
                           'weak') WHERE thread_id = 'main'";
            Ok(w.t3.execute_batch(sql)?)
        }),
        ("Claude still has it open", Keep::OpenInApp, |w| {
            running(w, std::process::id(), CLAUDE)
        }),
        ("Codex still has it open", Keep::OpenInApp, |w| {
            let locks = w.home().join(".codex/thread-writer-locks");
            fs::create_dir_all(&locks)?;
            Ok(fs::write(locks.join(format!("{CODEX}.lock")), "")?)
        }),
    ];
    for (what, keep, change) in cases {
        let world = World::new()?;
        world.add_family()?;
        change(&world)?;
        let before = world.originals()?;
        let done = world.clean(DUE)?;
        assert!(
            done.deleted.is_empty() && done.archived.is_empty(),
            "{what}: {done:?}"
        );
        assert!(
            done.kept.get(keep).is_some_and(|n| *n >= 5),
            "{what}: {done:?}"
        );
        assert_eq!(world.originals()?, before, "{what}");
        assert!(
            world.saved()?.values().all(|(deleted, _)| !deleted),
            "{what}"
        );
    }
    Ok(())
}

#[test]
fn claude_exclusions_distinguish_nested_paths_and_hyphenated_siblings() -> Result<()> {
    for (exclude, folder, cwd, keep) in [
        ("/work//private", "-work-private", "/work/private", true),
        ("/work/./private", "-work-private", "/work/private", true),
        ("/work/app", "-work-app-ios", "/work/app/ios", true),
        ("/work/app", "-work-app-ios", "/work/app-ios", false),
    ] {
        let w = World::new()?;
        w.thread("main", None, json!({}))?;
        w.ran("main", "claudeAgent", CLAUDE)?;
        let dir = w.home().join(".claude/projects").join(folder);
        fs::create_dir_all(&dir)?;
        let log = dir.join(format!("{CLAUDE}.jsonl"));
        let line =
            json!({"type":"user","timestamp":date(2),"cwd":cwd,"message":{"content":"hello"}});
        fs::write(&log, format!("{{\"type\":\"custom-title\"}}\n{line}\n"))?;
        let mut config = combined_config();
        config.sources.exclude_projects.push(exclude.into());
        let mut db = Writer::open(&w.db())?;
        let (saved, done) = run_only(&w.home(), &mut db, DUE, None, &[], &config)?;
        assert!(saved.failed.is_empty(), "{saved:?}");
        assert_eq!(log.exists(), keep, "{exclude} {cwd} {done:?}");
        assert_eq!(db.source(&SourceId::new(App::T3, "main"))?.is_none(), keep);
    }
    Ok(())
}

#[test]
fn a_damaged_codex_header_cannot_bypass_exclusions_or_hold_other_sessions() -> Result<()> {
    let w = World::new()?;
    w.thread("main", None, json!({}))?;
    w.ran("main", "codex", CODEX)?;
    let log = w.codex_log(CODEX, &["reply"], true)?;
    fs::write(&log, "{broken header\n")?;
    let other = w.settled_rollout(FORK, None)?;
    let config: Config = toml::from_str("[sources]\nexclude_projects = ['/work/private']")?;
    let mut db = Writer::open(&w.db())?;
    let (saved, done) = run_only(&w.home(), &mut db, DUE, None, &[], &config)?;
    assert!(
        saved.failed.iter().any(|why| why.contains(CODEX)),
        "{saved:?}"
    );
    assert!(db.source(&SourceId::new(App::T3, "main"))?.is_none());
    assert!(log.exists() && !other.exists(), "{done:?}");
    Ok(())
}

#[test]
fn a_guardian_review_naming_a_fork_base_has_its_own_retention() -> Result<()> {
    let w = World::new()?;
    let base = w.settled_rollout(CODEX, None)?;
    let fork = w.settled_rollout(FORK, Some(CODEX))?;
    let review = w.codex_log(TIP, &["Allowed"], false)?;
    let log = fs::read_to_string(&review)?;
    let (first, body) = log.split_once('\n').unwrap();
    let mut meta: Value = serde_json::from_str(first)?;
    meta["payload"]["source"] = json!({"subagent":{"other":"guardian"}});
    meta["payload"]["parent_thread_id"] = json!(CODEX);
    fs::write(&review, format!("{meta}\n{body}"))?;
    let done = w.clean(DUE)?;
    assert_eq!(done.reviews, 1, "{done:?}");
    assert!(
        !base.exists() && !fork.exists() && !review.exists(),
        "{done:?}"
    );
    Ok(())
}

#[test]
fn excluded_claude_copy_protects_the_whole_family() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    world.save()?;
    let other = world.home().join(".claude/projects/-work-private-sub");
    fs::create_dir_all(&other)?;
    fs::write(other.join(format!("{CLAUDE}.jsonl")), "different")?;
    let before = world.files()?;
    let config: Config = toml::from_str("[sources]\nexclude_projects = ['/work/private/']")?;
    let mut db = Writer::open(&world.db())?;
    let (_, done) = run_only(&world.home(), &mut db, DUE, None, &[], &config)?;
    assert!(
        done.deleted.is_empty() && done.archived.is_empty(),
        "{done:?}"
    );
    assert_eq!(world.files()?, before);
    Ok(())
}

fn running(world: &World, pid: u32, session: &str) -> Result<()> {
    let folder = world.home().join(".claude/sessions");
    fs::create_dir_all(&folder)?;
    let session = json!({ "pid": pid, "sessionId": session });
    Ok(fs::write(folder.join("1.json"), session.to_string())?)
}

fn app_list(world: &World, ids: &[&str]) -> Result<()> {
    fs::create_dir_all(world.home().join(".codex/sqlite"))?;
    let db = Connection::open(world.home().join(".codex/sqlite/codex.db"))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS local_thread_catalog
            (host_id TEXT, thread_id TEXT, missing_candidate INTEGER);
         CREATE TABLE IF NOT EXISTS local_thread_catalog_sync_state
            (host_id TEXT PRIMARY KEY, last_full_reconciled_at INTEGER);
         DELETE FROM local_thread_catalog;
         INSERT OR REPLACE INTO local_thread_catalog_sync_state VALUES ('local', 1)",
    )?;
    for id in ids {
        let sql = "INSERT INTO local_thread_catalog VALUES ('local', ?1, 0)";
        db.execute(sql, [id])?;
    }
    Ok(())
}

fn comparison_was_requested(world: &World) -> Result<bool> {
    let db = Connection::open(world.home().join(".codex/sqlite/codex.db"))?;
    let sql = "SELECT last_full_reconciled_at IS NULL FROM local_thread_catalog_sync_state";
    Ok(db.query_row(sql, [], |r| r.get(0))?)
}

#[test]
fn what_is_over_does_not_hold_a_chat() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    let merged = json!([{ "url": "u", "snapshot": { "state": "merged" } }]);
    world.set(
        "main",
        json!({ "pullRequests": merged, "branchPullRequest": { "url": "u" } }),
    )?;
    world.t3.execute_batch(
        "INSERT INTO orchestration_v2_projection_runs (thread_id, status) VALUES ('main', 'completed');
         INSERT INTO orchestration_v2_projection_subagents
            VALUES ('main', 'codex-delegate', 'completed', 'delivered'), ('main', NULL, 'idle', NULL);
         INSERT INTO scheduled_tasks VALUES ('main', 0, 'existing'), ('main', 1, 'new_thread');",
    )?;
    world.set(
        "codex-delegate",
        json!({ "pinnedAt": "2026-12-01T10:00:00.000Z", "archivedAt": "2026-12-01T11:00:00.000Z" }),
    )?;
    running(&world, PID_THAT_CANNOT_EXIST, CLAUDE)?;
    app_list(&world, &[&CODEX.replace("01a", "01f")])?;
    assert_eq!(world.clean(DUE)?.deleted.len(), 1);
    Ok(())
}

#[test]
fn a_broken_file_of_a_claude_that_has_ended_holds_nothing() -> Result<()> {
    for text in ["", "{\"pid\":4294967295,\"sess"] {
        let world = World::new()?;
        world.add_family()?;
        running(&world, PID_THAT_CANNOT_EXIST, "x")?;
        app_list(&world, &[])?;
        let name = format!(".claude/sessions/{}.json", PID_THAT_CANNOT_EXIST);
        fs::write(world.home().join(name), text)?;
        world.save()?;
        let db = Reader::open(&world.db())?;
        assert_eq!(report(&world.home(), &db, DUE, None)?.notes.len(), 1);
        let done = world.clean(DUE)?;
        assert_eq!((done.deleted.len(), done.notes.len()), (1, 1), "{done:?}");
        assert!(done.notes[0].contains("4294967295.json"), "{done:?}");
    }
    Ok(())
}

#[test]
fn a_side_chat_is_finished_when_the_thread_beside_it_is() -> Result<()> {
    let side = json!({
        "lineage": { "parentThreadId": "main", "relationshipToParent": "fork", "sideChat": true },
        "settledOverride": null, "settledAt": null,
        "unsettledAt": "2026-12-01T09:00:00.000Z",
    });
    let world = World::new()?;
    world.add_family()?;
    world.thread("side", Some("main"), side.clone())?;
    world.clean(DUE)?;
    let left = world.originals()?;
    assert!(
        !left.iter().any(|id| id == "t3:side" || id == "t3:main"),
        "{left:?}"
    );

    let world = World::new()?;
    world.add_family()?;
    world.thread("side", Some("main"), side)?;
    world.set("main", json!({ "unsettledAt": "2026-12-01T12:00:00.000Z" }))?;
    let done = world.clean(DUE)?;
    assert!(done.deleted.is_empty(), "{done:?}");
    let left = world.originals()?;
    assert!(
        left.contains("t3:side") && left.contains("t3:main"),
        "{left:?}"
    );
    Ok(())
}

#[test]
fn a_thread_that_ran_in_antigravity_goes_like_any_other() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    world.thread("a", Some("main"), json!({ "provider": "antigravity" }))?;
    world.ran("a", "antigravity", "x")?;
    world.say_in_t3("a", 2, "Said in Antigravity")?;
    let done = world.clean(DUE)?;
    let left = world.originals()?;
    assert!(
        !left.iter().any(|id| id == "t3:a" || id == "t3:main"),
        "{done:?}"
    );
    let (deleted, entries) = &world.saved()?["t3:a"];
    assert!(deleted);
    assert!(
        entries
            .iter()
            .any(|e| e.text.contains("Said in Antigravity")),
        "{entries:?}"
    );
    Ok(())
}

#[test]
fn the_files_antigravity_kept_for_t3_go_with_the_thread() -> Result<()> {
    const GOES: &str = "11111111-1111-4111-8111-111111111111";
    const SHARED: &str = "22222222-2222-4222-8222-222222222222";
    let world = World::new()?;
    world.add_family()?;
    world.thread("a", Some("main"), json!({}))?;
    world.ran("a", "antigravity", GOES)?;
    world.ran("a", "antigravity", SHARED)?;
    world.thread(
        "other",
        None,
        json!({ "settledOverride": null, "settledAt": null }),
    )?;
    world.ran("other", "antigravity", SHARED)?;
    world.ran("other", "antigravity", "../../../not-a-session")?;
    let data = world
        .home()
        .join(".t3/userdata/providers/antigravity/setup/antigravity-acp");
    let mut files = vec![];
    for session in [GOES, SHARED] {
        for name in [
            "conversations/#.db",
            "conversations/#.db-wal",
            "annotations/#.pbtxt",
        ] {
            files.push(data.join(name.replace('#', session)));
        }
        files.push(
            data.join("brain")
                .join(session)
                .join("logs/transcript.jsonl"),
        );
    }
    files.push(data.join("conversations/of-no-thread.db"));
    for file in &files {
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(file, "kept by Antigravity")?;
    }
    let done = world.clean(DUE)?;
    assert!(!world.originals()?.contains("t3:a"), "{done:?}");
    let left: Vec<_> = files.iter().filter(|f| f.exists()).collect();
    assert_eq!(left, files[4..].iter().collect::<Vec<_>>());
    assert!(!data.join("brain").join(GOES).exists());
    Ok(())
}

#[test]
fn a_shared_antigravity_session_still_reports_an_unreadable_folder() -> Result<()> {
    let world = World::new()?;
    let session = "22222222-2222-4222-8222-222222222222";
    world.thread("due", None, json!({}))?;
    world.ran("due", "antigravity", session)?;
    world.ran("open", "antigravity", session)?;
    let root = world.home().join(".t3/userdata/providers/antigravity");
    fs::create_dir_all(root.parent().unwrap())?;
    fs::write(&root, "not a directory")?;
    let deleters = delete::open(&world.home());
    let t3 = deleters.iter().find(|d| d.store() == App::T3).unwrap();
    let error = t3.delete("due").unwrap_err();
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::NotADirectory
    );
    assert!(world.originals()?.contains("t3:open"));
    assert_eq!(fs::read_to_string(root)?, "not a directory");
    Ok(())
}

#[test]
fn standalone_codex_exec_stays_after_retention() -> Result<()> {
    let world = World::new()?;
    let id = |n: u32| CODEX.replace("01a0", &format!("01c{n}"));
    world.codex_log(&id(1), &["One"], false)?;
    world.codex_log(&id(2), &["Two"], false)?;
    let codex = &world.codex;
    codex.execute_batch("ALTER TABLE threads ADD COLUMN source TEXT DEFAULT 'vscode'")?;
    codex.execute("UPDATE threads SET source = 'exec' WHERE id = ?1", [id(1)])?;
    let run = format!("codex:{}", id(1));

    let done = world.clean(DUE + DAY)?;
    assert!(
        done.archived.is_empty() && done.deleted.is_empty(),
        "{done:?}"
    );
    assert!(world.originals()?.contains(&run));
    assert!(world.saved()?[&run].1.is_empty());
    Ok(())
}

#[test]
fn standalone_chats_stay_regardless_of_app_archive_state() -> Result<()> {
    let world = World::new()?;
    let id = |n: u32| CODEX.replace("01a0", &format!("01b{n}"));
    world.claude_log("archived", &["One"])?;
    let archived = json!({ "isArchived": true, "archiveSetAtMs": FINISHED });
    let record = world.record("1", "archived", archived.clone())?;
    world.claude_log("not", &["Two"])?;
    world.record("2", "not", json!({ "isArchived": false }))?;
    world.claude_log("twice", &["Three"])?;
    world.record("3", "twice", archived)?;
    world.record("4", "x", json!({ "lastAssistantCliSessionId": "twice" }))?;
    let codex = world.codex_log(&id(1), &["Four"], true)?;
    world.codex_log(&id(2), &["Five"], false)?;

    let before = world.originals()?;
    let done = world.clean(DUE + 1000 * DAY)?;
    assert!(
        done.deleted.is_empty() && done.archived.is_empty(),
        "{done:?}"
    );
    assert_eq!(done.kept[&Keep::OutsideT3], 8);
    assert!(record.exists() && codex.exists());
    assert_eq!(world.originals()?, before);
    let db = Reader::open(&world.db())?;
    for id in ["claude:archived".into(), format!("codex:{}", id(1))] {
        let chat = db.chat(db.source(&id.parse()?)?.unwrap().chat)?.unwrap();
        assert_eq!(chat.details.finished, None);
        assert!(world.saved()?[&id].1.is_empty());
    }
    Ok(())
}

#[test]
fn standalone_side_questions_stay_open_when_the_parent_is_archived() -> Result<()> {
    let world = World::new()?;
    let id = |n: u32| CODEX.replace("01a0", &format!("01b{n}"));
    let archived = json!({ "sessionId": "local_main", "isArchived": true,
                           "archiveSetAtMs": FINISHED });
    world.claude_log("main", &["One"])?;
    world.record("main", "main", archived)?;
    let beside = |main: &str, btw: bool| json!({ "isArchived": false, "spawnedFrom": { "sessionId": main, "btw": btw } });
    world.claude_log("side", &["Two"])?;
    let side = world.record("side", "side", beside("local_main", true))?;
    world.claude_log("fork", &["Three"])?;
    world.record("fork", "fork", beside("local_main", false))?;
    world.claude_log("early", &["Four"])?;
    world.record("early", "early", beside("local_open", true))?;
    world.record("open", "stays", json!({ "sessionId": "local_open" }))?;

    world.codex_log(&id(1), &["Five"], true)?;
    world.codex_log(&id(2), &["Six"], false)?;
    world.codex_log(&id(3), &["Seven"], false)?;
    world
        .codex
        .execute("ALTER TABLE threads ADD attached_thread_parent_id TEXT", [])?;
    let open = CODEX.replace("01a", "01f");
    for (side, main) in [(id(2), id(1)), (id(3), open)] {
        let set = "UPDATE threads SET attached_thread_parent_id = ?2 WHERE id = ?1";
        world.codex.execute(set, (side, main))?;
    }

    let before = world.originals()?;
    let bytes = fs::read(&side)?;
    let done = world.clean(DUE + 1000 * DAY)?;
    assert!(
        done.deleted.is_empty() && done.archived.is_empty(),
        "{done:?}"
    );
    assert_eq!(fs::read(side)?, bytes);
    assert_eq!(world.originals()?, before);
    Ok(())
}

#[test]
fn a_claude_side_question_detached_after_selection_stays_open() -> Result<()> {
    let world = World::new()?;
    world.thread("side", None, json!({}))?;
    world.ran("side", "claudeAgent", "side")?;
    world.record(
        "parent",
        "parent",
        json!({
            "sessionId": "parent", "isArchived": true, "archiveSetAtMs": FINISHED
        }),
    )?;
    world.claude_log("side", &["Keep open"])?;
    let mut side = json!({
        "spawnedFrom": { "sessionId": "parent", "btw": true }, "isArchived": false
    });
    world.record("side", "side", side.clone())?;
    world.save()?;
    let home = world.home();
    let stores = extract::open(&home)?;
    let mut db = Writer::open(&world.db())?;
    let config = combined_config();
    let mut clean = Clean::new(
        &home,
        &stores,
        delete::open(&home),
        &db,
        DUE,
        &config,
        Selection::default(),
    )?;
    let mut done = Cleaned::default();
    let mut families = families(&db, &mut done)?;
    chosen(
        &mut families,
        &[SourceId::new(App::Claude, "side")],
        config.delete,
    );
    let group = clean.groups(&families).pop().unwrap();
    let mut plan = clean.plan(&db, &group, &mut done, None).unwrap();
    assert!(!plan.archive.is_empty());
    side["lineageDetached"] = json!(true);
    let record = world.record("side", "side", side)?;
    let before = fs::read(&record)?;
    assert!(clean
        .archive(&mut db, &group, &mut plan, &mut done)
        .is_err());
    assert_eq!(fs::read(&record)?, before);
    Ok(())
}

#[test]
fn a_listed_chat_waits_for_retention_but_not_for_the_sidebar() -> Result<()> {
    for as_bytes in [false, true] {
        let world = World::new()?;
        world.add_family()?;
        app_list(&world, &[CODEX])?;
        let app = Connection::open(world.home().join(".codex/sqlite/codex.db"))?;
        if as_bytes {
            app.execute(
                "UPDATE local_thread_catalog SET thread_id = CAST(thread_id AS BLOB)",
                [],
            )?;
        }
        let empty = world.home().join(".codex/visualizations/2026").join(CODEX);
        fs::create_dir_all(&empty)?;
        let log = format!("rollout-2026-12-01T10-00-00-{CODEX}.jsonl");
        let original = world.home().join(".codex/sessions/2026/12/01").join(&log);
        let moved = world.home().join(".codex/archived_sessions").join(log);
        let config: Config = toml::from_str("[cleanup]\nretention_seconds = 10")?;
        let due = FINISHED + 10_000;
        let mut db = Writer::open(&world.db())?;
        let (_, early) = run_only(&world.home(), &mut db, due - 1, None, &[], &config)?;
        assert!(early.archived.is_empty() && early.deleted.is_empty());
        assert!(original.exists() && !moved.exists());
        assert!(!comparison_was_requested(&world)?);
        let preview = report_only(&world.home(), &db, due, None, &[], &config)?;
        assert_eq!(preview.archived.get(&App::Codex), Some(&1));
        assert_eq!(preview.archived.get(&App::Claude), Some(&1));
        assert_eq!(preview.deleted.len(), 1);
        assert!(original.exists() && !moved.exists());
        let (_, done) = run_only(&world.home(), &mut db, due, None, &[], &config)?;
        assert_eq!(done.archived, preview.archived);
        assert_eq!(done.deleted.len(), 1, "{done:?}");
        assert!(!original.exists() && !moved.exists() && !empty.exists());
        let saved = db.source(&SourceId::new(App::Codex, CODEX))?.unwrap();
        assert_eq!(Path::new(&saved.location), moved);
        assert!(comparison_was_requested(&world)?);
        assert_eq!(
            app.query_row("SELECT count(*) FROM local_thread_catalog", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
    }
    Ok(())
}

#[test]
fn a_failed_sidebar_refresh_is_only_a_note() -> Result<()> {
    let w = World::new()?;
    w.add_family()?;
    app_list(&w, &[CODEX])?;
    let app = Connection::open(w.home().join(".codex/sqlite/codex.db"))?;
    app.execute_batch(
        "ALTER TABLE local_thread_catalog RENAME TO chats;
        ALTER TABLE local_thread_catalog_sync_state RENAME TO other",
    )?;
    let done = w.clean(DUE)?;
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    assert!(done.failed.is_empty());
    assert!(done.notes.iter().any(|s| s.contains("ChatGPT")));
    Ok(())
}

#[test]
fn a_codex_subagent_stays_and_goes_with_the_chat_that_started_it() -> Result<()> {
    let world = World::new()?;
    let id = |n: u32| CODEX.replace("01a0", &format!("01b{n}"));
    let (parent, child, orphan) = (id(1), id(2), id(3));
    world.thread("parent", None, json!({"settledOverride":null}))?;
    world.ran("parent", "codex", &parent)?;
    world.codex_log(&parent, &["Asked"], false)?;
    world.codex_child(&child, &parent, true)?;
    world.codex_child(&orphan, &id(9), false)?;
    world.save()?;
    let db = Reader::open(&world.db())?;
    let chat = |id: &str| -> Result<Chat> {
        let source = db.source(&SourceId::new(App::Codex, id))?.unwrap();
        Ok(db.chat(source.chat)?.unwrap())
    };
    let started_by = chat(&child)?.details.started_by;
    assert_eq!(started_by, Some(chat(&parent)?.id));
    assert_eq!(chat(&orphan)?.details.started_by, None);

    let done = world.clean(DUE + DAY)?;
    assert!(done.deleted.is_empty(), "{done:?}");
    assert!(world.originals()?.contains(&format!("codex:{child}")));

    world.set("parent", json!({"settledOverride":"settled"}))?;
    let done = world.clean(DUE + DAY)?;
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    assert_eq!(done.deleted[0].chats, 2);
    let left = world.originals()?;
    assert!(!left.contains(&format!("codex:{child}")));
    assert!(left.contains(&format!("codex:{orphan}")));
    Ok(())
}

#[test]
fn a_checked_claude_agent_can_move_before_retry() -> Result<()> {
    let w = World::new()?;
    w.settled_log("claudeAgent", CLAUDE)?;
    w.claude_log(CLAUDE, &["Original"])?;
    let agents = w.project().join(CLAUDE).join("subagents");
    fs::create_dir_all(&agents)?;
    fs::write(
        agents.join("agent-a1.jsonl"),
        claude_lines(&["Original child"]),
    )?;
    let deleters = around(&w, |step| {
        if step == format!("after t3:{CLAUDE}") {
            panic!("stop just after deleting T3");
        }
    });
    assert!(catch_unwind(AssertUnwindSafe(|| w.clean_with(DUE, deleters))).is_err());
    assert!(!w.originals()?.contains(&format!("t3:{CLAUDE}")));

    let moved = w.project().with_file_name("-moved");
    fs::rename(w.project(), &moved)?;
    w.save()?;
    let preview = report(&w.home(), &Reader::open(&w.db())?, DUE + DAY, None)?;
    assert_eq!(preview.deleted.len(), 1, "{preview:?}");
    let done = w.clean(DUE + DAY)?;
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    assert!(!moved.join(CLAUDE).join("subagents/agent-a1.jsonl").exists());
    Ok(())
}

#[test]
fn a_new_provider_child_after_t3_deletion_stays_on_every_retry() -> Result<()> {
    for (driver, parent) in [("claudeAgent", CLAUDE), ("codex", CODEX)] {
        let w = World::new()?;
        w.settled_log(driver, parent)?;
        if parent == CLAUDE {
            w.claude_log(parent, &["Original"])?;
        } else {
            w.codex_log(parent, &["Original"], true)?;
        }
        let deleters = around(&w, move |step| {
            if step == format!("after t3:{parent}") {
                panic!("stop just after deleting T3");
            }
        });
        assert!(catch_unwind(AssertUnwindSafe(|| w.clean_with(DUE, deleters))).is_err());
        assert!(!w.originals()?.contains(&format!("t3:{parent}")));

        if parent == CLAUDE {
            let agents = w.project().join(parent).join("subagents");
            fs::create_dir_all(&agents)?;
            fs::write(agents.join("agent-a1.jsonl"), claude_lines(&["New child"]))?;
        } else {
            w.codex_child(FORK, parent, true)?;
        }
        let originals = w.originals()?;
        for now in [DUE + DAY, DUE + 30 * DAY] {
            let done = w.clean(now)?;
            assert!(done.deleted.is_empty(), "{driver}: {done:?}");
            assert_eq!(
                done.kept.get(&Keep::UnclearLog),
                Some(&2),
                "{driver}: {done:?}"
            );
            assert_eq!(w.originals()?, originals);
            let preview = report(&w.home(), &Reader::open(&w.db())?, now, None)?;
            assert!(preview.deleted.is_empty(), "{driver}: {preview:?}");
            assert_eq!(preview.kept.get(&Keep::UnclearLog), Some(&2));
        }
    }
    Ok(())
}

#[test]
fn an_interrupted_codex_subagent_delete_can_retry_with_its_t3_parent() -> Result<()> {
    let w = World::new()?;
    w.settled_log("codex", CODEX)?;
    w.codex_log(CODEX, &["Asked"], true)?;
    w.codex_child(FORK, CODEX, true)?;
    w.save()?;
    let before = w.saved()?;
    let deleters = around(&w, |step| {
        if step == format!("before codex:{FORK}") {
            panic!("stop before deleting the subagent");
        }
    });
    assert!(catch_unwind(AssertUnwindSafe(|| w.clean_with(DUE, deleters))).is_err());
    let left = w.originals()?;
    assert!(!left.contains(&format!("t3:{CODEX}")));
    assert!(left.contains(&format!("codex:{FORK}")));
    assert!(left.contains(&format!("codex:{CODEX}")));
    w.codex
        .execute("UPDATE threads SET is_pinned=1 WHERE id=?1", [FORK])?;
    assert!(w.clean(DUE)?.deleted.is_empty());
    assert_eq!(w.originals()?, left);
    w.codex
        .execute("UPDATE threads SET is_pinned=0 WHERE id=?1", [FORK])?;
    let preview = report(&w.home(), &Reader::open(&w.db())?, DUE, None)?;
    assert_eq!(preview.deleted.len(), 1, "{preview:?}");
    let done = w.clean(DUE)?;
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    let remaining = w.originals()?;
    assert!(!remaining.contains(&format!("codex:{FORK}")));
    assert!(!remaining.contains(&format!("codex:{CODEX}")));
    let after = w.saved()?;
    for (id, (_, entries)) in before {
        assert_eq!(after[&id].1, entries);
    }
    Ok(())
}

#[test]
fn a_t3_fork_sharing_standalone_codex_history_holds_both_logs() -> Result<()> {
    let w = World::new()?;
    w.rollout(CODEX, None)?;
    w.settled_rollout(FORK, Some(CODEX))?;
    w.save()?;
    let before = w.originals()?;
    let now = DUE + 30 * DAY;
    let preview = report(&w.home(), &Reader::open(&w.db())?, now, None)?;
    for result in [preview, w.clean(now)?] {
        assert!(result.deleted.is_empty() && result.archived.is_empty());
        assert_eq!(
            result.kept.get(&Keep::StandaloneHistory),
            Some(&2),
            "{result:?}"
        );
    }
    assert_eq!(before, w.originals()?);
    w.settled_log("codex", CODEX)?;
    assert_eq!(w.clean(now)?.deleted.len(), 2);
    Ok(())
}

#[test]
fn a_review_by_codex_s_guardian_is_deleted_after_a_day_and_never_saved() -> Result<()> {
    let world = World::new()?;
    let id = |n: u32| CODEX.replace("01a0", &format!("01b{n}"));
    for n in 1..=2 {
        let log = world.codex_log(&id(n), &["Allowed"], false)?;
        let text = fs::read_to_string(&log)?;
        let meta = r#""payload":{"source":{"subagent":{"other":"guardian"}},"#;
        fs::write(&log, text.replacen(r#""payload":{"#, meta, 1))?;
    }
    let is_there = |n: u32| -> Result<bool> {
        let sql = "SELECT count(*) FROM threads WHERE id = ?1";
        let row: i64 = world.codex.query_row(sql, [id(n)], |r| r.get(0))?;
        let files = world.files()?;
        let log = files.keys().any(|p| p.to_string_lossy().contains(&id(n)));
        assert_eq!(log, row == 1);
        Ok(log)
    };
    let locks = world.home().join(".codex/thread-writer-locks");
    fs::create_dir_all(&locks)?;
    let lock = locks.join(format!("{}.lock", id(2)));
    fs::write(&lock, "")?;

    let said = FINISHED - HOUR + 2000;
    assert_eq!(world.clean(said + DAY - 1)?.reviews, 0);
    assert!(is_there(1)? && is_there(2)?);
    let db = Reader::open(&world.db())?;
    let config: Config =
        toml::from_str("[cleanup]\nretention_seconds = 1\nguardian_review_seconds = 3")?;
    assert_eq!(
        report_only(&world.home(), &db, said + 2_999, None, &[], &config)?.reviews,
        0
    );
    assert_eq!(
        report_only(&world.home(), &db, said + 3_000, None, &[], &config)?.reviews,
        1
    );
    let (_, done) = run_only(
        &world.home(),
        &mut Writer::open(&world.db())?,
        said + 2_999,
        None,
        &[],
        &config,
    )?;
    assert_eq!(done.reviews, 0);
    assert_eq!(report(&world.home(), &db, said + DAY, None)?.reviews, 1);
    assert!(is_there(1)?);
    assert_eq!(world.clean(said + DAY)?.reviews, 1);
    assert!(!is_there(1)? && is_there(2)?);
    fs::remove_file(lock)?;
    assert_eq!(world.clean(said + DAY)?.reviews, 1);
    assert!(!is_there(2)?);
    assert!(world.saved()?.keys().all(|ids| !ids.contains("01b")));
    Ok(())
}

#[test]
fn logs_of_codex_that_can_not_be_listed_hold_up_no_other_chat() -> Result<()> {
    let world = World::new()?;
    world.claude_log("direct", &["Direct in Claude"])?;
    let archived = json!({ "isArchived": true, "archiveSetAtMs": FINISHED });
    world.record("9", "direct", archived)?;
    world.settled_log("claudeAgent", "direct")?;
    world.save()?;
    let sessions = world.home().join(".codex/sessions");
    fs::rename(&sessions, world.home().join(".codex/moved"))?;
    fs::write(&sessions, "")?;
    let mut db = Writer::open(&world.db())?;
    let (saved, done) = run(&world.home(), &mut db, DUE, None)?;
    assert!(!saved.failed.is_empty() && !done.failed.is_empty());
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    Ok(())
}

#[test]
fn provider_archiving_waits_for_retention_and_rechecks_before_t3() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    let record = world.record("1", CLAUDE, json!({}))?;
    let text = |archived: bool| {
        format!(
            r#"{{"z":{{"isArchived":false}},"cliSessionId":"{CLAUDE}", "n":1.50,"isArchived":{archived},"a":"\"isArchived\":false"}}"#
        )
    };
    fs::write(&record, text(false))?;
    let other = world.record("2", "stays", json!({ "isArchived": false }))?;
    let untouched = fs::read(&other)?;
    let archived = |done: &Cleaned| done.archived.get(&App::Claude).copied();

    assert_eq!(archived(&world.clean(FINISHED - 1)?), None);
    running(&world, std::process::id(), CLAUDE)?;
    assert_eq!(archived(&world.clean(FINISHED)?), None);
    assert_eq!(fs::read_to_string(&record)?, text(false));
    running(&world, PID_THAT_CANNOT_EXIST, CLAUDE)?;

    assert_eq!(archived(&world.clean(DUE - 1)?), None);
    assert_eq!(fs::read_to_string(&record)?, text(false));
    let t3 = Connection::open(world.home().join(".t3/userdata/statev2.sqlite"))?;
    let deleters = around(&world, move |step| {
        if step == "after archive" {
            t3.execute("UPDATE orchestration_v2_projection_threads SET payload_json=json_set(payload_json,'$.settledOverride','active') WHERE thread_id='main'", []).unwrap();
        }
    });
    let done = world.clean_with(DUE, deleters)?;
    assert!(done.deleted.is_empty(), "{done:?}");
    assert_eq!(fs::read_to_string(&record)?, text(true));
    let row: (bool, i64, String) = world.codex.query_row(
        "SELECT archived, archived_at, rollout_path FROM threads WHERE id = ?1",
        [CODEX],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert!(row.0 && row.1 == DUE / 1000 && Path::new(&row.2).exists());
    assert!(world.originals()?.contains("t3:main"));
    world.set("main", json!({"settledOverride":"settled"}))?;
    let retry = world.clean(DUE + DAY)?;
    assert_eq!(archived(&retry), None);
    assert_eq!(retry.deleted.len(), 1, "{retry:?}");
    assert!(!record.exists());
    assert_eq!(fs::read(&other)?, untouched);
    assert_eq!(fs::read_dir(other.parent().unwrap())?.count(), 1);
    Ok(())
}

#[test]
fn archive_failure_keeps_the_group_until_retry() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    let record = world.record("1", CLAUDE, json!({}))?;
    let before = world.originals()?;
    let done = world.clean(DUE)?;
    assert!(!done.archived.contains_key(&App::Claude) && !done.failed.is_empty());
    assert!(done.deleted.is_empty());
    assert_eq!(world.originals()?, before);
    world.record("1", CLAUDE, json!({"isArchived": false}))?;
    assert_eq!(world.clean(DUE)?.deleted.len(), 1);
    assert!(!record.exists());
    Ok(())
}

#[test]
fn an_unrecoverable_journal_does_not_stop_unrelated_saves() -> Result<()> {
    let w = World::new()?;
    let app = w.home().join(delete::OPENCODE_DATABASE);
    fs::rename(&app, app.with_extension("original"))?;
    fs::write(&app, b"damaged database page")?;
    fs::write(app.with_extension("db-journal"), b"unfinished")?;
    w.thread("unrelated", None, json!({}))?;
    w.say_in_t3("unrelated", 2, "Another conversation")?;
    let (saved, _) = run(&w.home(), &mut Writer::open(&w.db())?, FINISHED, None)?;
    assert!(
        saved
            .failed
            .iter()
            .any(|error| error.contains("cannot recover")),
        "{saved:?}"
    );
    assert!(w
        .saved()?
        .values()
        .flat_map(|(_, entries)| entries)
        .any(|e| e.text == "Another conversation"));
    Ok(())
}

#[test]
fn half_a_change_in_a_database_is_undone_first() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    let path = world.home().join(".t3/userdata/statev2.sqlite");
    let journal = path.with_extension("sqlite-journal");
    let whole = world.originals()?;
    world.t3.execute_batch(
        "PRAGMA cache_size = 1; BEGIN;
         UPDATE orchestration_v2_projection_messages SET payload_json = randomblob(100000);
         DELETE FROM orchestration_v2_projection_threads;",
    )?;
    let half = (fs::read(&path)?, fs::read(&journal)?);
    world.t3.execute_batch("ROLLBACK")?;
    fs::write(&path, half.0)?;
    fs::write(&journal, half.1)?;
    assert!(!world.originals()?.contains("t3:main"));

    let done = world.clean(FINISHED)?;
    assert!(done.failed.is_empty() && !journal.exists());
    assert_eq!(world.originals()?, whole);
    assert_eq!(world.clean(DUE)?.deleted.len(), 1);
    Ok(())
}

#[test]
fn a_folder_with_something_in_it_is_left_alone() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    let folder = world.home().join(".codex/visualizations").join(CODEX);
    fs::create_dir_all(&folder)?;
    fs::write(folder.join("chart.html"), "A chart")?;
    assert_eq!(world.clean(DUE)?.deleted.len(), 1);
    assert!(folder.join("chart.html").exists());
    Ok(())
}

#[test]
fn a_saved_copy_that_is_not_the_same_stops_everything() -> Result<()> {
    type Change = fn(&mut Vec<Entry>);
    let changes: [Change; 3] = [
        |entries| drop(entries.pop()),
        |entries| entries[0].text.push('!'),
        |entries| entries.reverse(),
    ];
    for change in changes {
        let world = World::new()?;
        world.add_family()?;
        world.say_in_t3("main", 2, "Second message")?;
        world.save()?;
        let mut db = Writer::open(&world.db())?;
        let source = db.source(&SourceId::new(App::T3, "main"))?.unwrap();
        let chat = db.chat(source.chat)?.unwrap();
        let mut entries = vec![];
        db.scan(chat.id, &Filter::default(), |entry| {
            entries.push(entry);
            Ok(true)
        })?;
        assert_eq!(entries.len(), 2);
        let good = entries.clone();
        change(&mut entries);
        assert_ne!(entries, good);
        let originals: Vec<_> = db
            .sources_of(chat.id)?
            .into_iter()
            .map(|s| Original {
                id: s.id,
                location: s.location,
                read_up_to: s.read_up_to,
                tokens: s.tokens,
            })
            .collect();
        db.save(&Save {
            chat: Some(chat.id),
            details: &chat.details,
            originals: &originals,
            text: Text::Replace(&entries),
            active: Default::default(),
        })?;
        drop(db);
        let before = world.originals()?;
        let done = world.clean(DUE)?;
        assert_eq!(done.kept.get(&Keep::Differs), Some(&5), "{done:?}");
        assert_eq!(done.failed.len(), 1);
        assert_eq!(world.originals()?, before);
    }
    Ok(())
}

struct Around {
    real: Box<dyn Deleter>,
    step: Rc<dyn Fn(&str)>,
}

impl Deleter for Around {
    fn store(&self) -> App {
        self.real.store()
    }
    fn deleted_together_with(&self, id: &str, there: &There) -> Result<Vec<SourceId>> {
        self.real.deleted_together_with(id, there)
    }
    fn files(&self, id: &str) -> Result<Vec<PathBuf>> {
        let files = self.real.files(id)?;
        if self.store() == App::Codex {
            (self.step)("after listing Codex files");
        }
        Ok(files)
    }
    fn size(&self, id: &str) -> Result<u64> {
        self.real.size(id)
    }
    fn archive(&self, id: &str, now: i64) -> Result<()> {
        (self.step)("before archive");
        self.real.archive(id, now)?;
        (self.step)("after archive");
        Ok(())
    }
    fn available(&self) -> Result<()> {
        self.real.available()
    }
    fn delete(&self, id: &str) -> Result<()> {
        (self.step)(&format!("before {}:{id}", self.store()));
        self.real.delete(id)?;
        (self.step)(&format!("after {}:{id}", self.store()));
        Ok(())
    }
    fn finish(&self) -> Result<()> {
        self.real.finish()
    }
}

fn around(world: &World, step: impl Fn(&str) + 'static) -> Vec<Box<dyn Deleter>> {
    let step: Rc<dyn Fn(&str)> = Rc::new(step);
    let real = delete::open(&world.home()).into_iter();
    real.map(|real| {
        let step = step.clone();
        Box::new(Around { real, step }) as _
    })
    .collect()
}

#[test]
fn a_run_that_is_stopped_anywhere_is_finished_by_the_next() -> Result<()> {
    let build = || -> Result<World> {
        let world = World::new()?;
        world.add_family()?;
        world.claude_log("direct", &["Direct in Claude"])?;
        let archived = json!({ "isArchived": true, "archiveSetAtMs": FINISHED });
        world.record("9", "direct", archived)?;
        world.settled_log("claudeAgent", "direct")?;
        world.codex_log(&CODEX.replace("01a", "01c"), &["Direct in Codex"], true)?;
        world.settled_log("codex", &CODEX.replace("01a", "01c"))?;
        Ok(world)
    };
    let expected = build()?;
    expected.save()?;
    let saved = expected.saved()?;
    assert_eq!(expected.clean(DUE)?.deleted.len(), 3);
    let (left, after) = (expected.originals()?, expected.saved()?);

    for stop in 0.. {
        let world = build()?;
        let all = world.originals()?;
        let steps = Cell::new(0);
        let name = Rc::new(RefCell::new(String::new()));
        let seen = name.clone();
        let deleters = around(&world, move |step| {
            steps.set(steps.get() + 1);
            *seen.borrow_mut() = step.into();
            assert!(steps.get() <= stop, "stopped");
        });
        let stopped = catch_unwind(AssertUnwindSafe(|| world.clean_with(DUE, deleters))).is_err();
        let name = name.borrow().clone();

        let db = Reader::open(&world.db())?;
        for id in all.difference(&world.originals()?) {
            let source = db.source(&id.parse()?)?.unwrap();
            assert_eq!(source.checked_at, Some(DUE), "{id}, {name}");
        }
        drop(db);
        for (chat, (_, entries)) in world.saved()? {
            assert_eq!(entries, saved[&chat].1, "{name}");
        }

        world.clean(DUE + DAY)?;
        assert_eq!(world.originals()?, left, "{name}");
        assert_eq!(world.saved()?, after, "{name}");
        assert!(!world
            .home()
            .join(".config/Claude/claude-code-sessions/a/b/local_9.json")
            .exists());
        if !stopped {
            assert!(stop > 12, "only {stop} steps");
            break;
        }
    }
    Ok(())
}

#[test]
fn archived_standalone_chats_stay_after_app_records_disappear() -> Result<()> {
    let world = World::new()?;
    world.claude_log("direct", &["Direct in Claude"])?;
    let archived = json!({ "isArchived": true, "archiveSetAtMs": FINISHED });
    let record = world.record("9", "direct", archived)?;
    let codex = CODEX.replace("01a", "01c");
    let log = world.codex_log(&codex, &["Direct in Codex"], true)?;
    assert_eq!(world.clean(FINISHED)?.deleted.len(), 0);
    fs::remove_file(record)?;
    world
        .codex
        .execute("DELETE FROM threads WHERE id = ?1", [&codex])?;
    let elsewhere = world.home().join(".codex/sessions/2026");
    fs::rename(&log, elsewhere.join(log.file_name().unwrap()))?;
    let db = Reader::open(&world.db())?;
    let preview = report(&world.home(), &db, DUE, None)?;
    assert!(preview.deleted.is_empty() && preview.archived.is_empty());
    let done = world.clean(DUE)?;
    assert!(done.deleted.is_empty() && done.archived.is_empty());
    assert!(elsewhere.join(log.file_name().unwrap()).exists());
    assert!(world.project().join("direct.jsonl").exists());
    Ok(())
}

#[test]
fn a_message_during_provider_archive_keeps_the_t3_thread() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    let log = world.project().join(format!("{CLAUDE}.jsonl"));
    let wrote = Cell::new(false);
    let deleters = around(&world, move |step| {
        if step == "after archive" && !wrote.replace(true) {
            append(&log, &claude_line_at("2026-12-31T11:00:00Z", "Late reply")).unwrap();
        }
    });
    let done = world.clean_with(DUE, deleters)?;
    assert_eq!(done.kept.get(&Keep::News), Some(&5), "{done:?}");
    assert!(world.originals()?.contains("t3:main"));
    let retry = world.clean(DUE + DAY)?;
    assert_eq!(retry.deleted.len(), 1, "{retry:?}");
    assert!(!world
        .saved()?
        .values()
        .any(|(_, entries)| entries.iter().any(|e| e.text == "Late reply")));
    Ok(())
}

#[test]
fn a_provider_write_during_cleanup_defers_removal_to_the_next_run() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    let log = world.project().join(format!("{CLAUDE}.jsonl"));
    let line = claude_line_at("2026-12-31T11:00:00Z", "Just in time");
    let (to, text) = (log.clone(), line);
    let deleters = around(&world, move |step| {
        if step == "after t3:main" {
            append(&to, &text).unwrap();
        }
    });
    let done = world.clean_with(DUE, deleters)?;
    assert_eq!(done.kept[&Keep::News], 5);
    assert!(log.exists());

    assert!(fs::read_to_string(&log)?.contains("Just in time"));
    let retry = world.clean(DUE + DAY)?;
    assert!(!log.exists(), "{retry:?}");
    assert!(!world
        .saved()?
        .values()
        .flat_map(|(_, entries)| entries)
        .any(|e| e.text == "Just in time"));
    Ok(())
}

const NEW_IN_CLAUDE: &str = r#"{"type":"assistant_v2","timestamp":"2026-12-01T10:00:03Z","message":{"content":"Not read"}}"#;
const NEW_IN_CODEX: &str = r#"{"type":"response_item","timestamp":"2026-12-01T10:00:03Z","payload":{"type":"message_v2","body":"Not read"}}"#;

#[test]
fn provider_content_cannot_override_t3_settlement_or_supply_text() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    world.save()?;
    let before = world.saved()?;
    let claude = world.project().join(format!("{CLAUDE}.jsonl"));
    let codex = world
        .files()?
        .into_keys()
        .find(|p| p.to_string_lossy().ends_with(&format!("{CODEX}.jsonl")))
        .unwrap();
    append(&world.home().join(codex), &format!("{NEW_IN_CODEX}\n{{"))?;
    append(
        &claude,
        &claude_line_at("2026-12-31T11:00:00Z", "Provider only"),
    )?;
    append(&claude, &format!("{NEW_IN_CLAUDE}\n{{"))?;
    let done = world.clean(DUE)?;
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    assert!(!claude.exists());
    let after = world.saved()?;
    for (id, (_, entries)) in before {
        assert_eq!(after[&id].1, entries);
    }
    Ok(())
}

#[test]
fn a_database_with_words_that_can_not_be_read_holds_its_family_and_nothing_else() -> Result<()> {
    for (name, app, change) in [
        (
            "message/human",
            App::T3,
            "
            UPDATE orchestration_v2_projection_messages SET role = 'human'
            WHERE thread_id = 'codex-delegate'",
        ),
        (
            "message/user",
            App::T3,
            "
            UPDATE orchestration_v2_projection_messages
            SET payload_json = json_object('body', 'Not read') WHERE thread_id = 'main'",
        ),
        (
            "spoken",
            App::T3,
            "
            INSERT INTO orchestration_v2_projection_turn_items VALUES ('new', 'main', NULL, 9,
                'spoken', 'completed', '2026-12-01T10:00:09Z', json_object('body', 'Not read'), NULL)",
        ),
        (
            "human",
            App::OpenCode,
            "
            UPDATE session_message SET type = 'human' WHERE session_id = 'ses_2'",
        ),
        (
            "user",
            App::OpenCode,
            "
            UPDATE session_message SET data = json_object('body', 'Not read')
            WHERE session_id = 'ses_1'",
        ),
        (
            "user/voice_note",
            App::OpenCode,
            "
            INSERT INTO session_part SELECT id, session_id, 0, 'voice_note', time_created,
                time_updated, json_object('body', 'Not read')
            FROM session_message WHERE session_id = 'ses_1'",
        ),
        (
            "session_v3",
            App::OpenCode,
            "CREATE TABLE session_v3 (id TEXT)",
        ),
    ] {
        let world = World::new()?;
        world.add_family()?;
        world.settled_log("claudeAgent", "other")?;
        world.claude_log("other", &["Another chat"])?;
        let db = if app == App::T3 {
            &world.t3
        } else {
            &world.opencode
        };
        db.execute_batch(change).with_context(|| name.to_owned())?;
        let mut before = world.originals()?;

        for deleted in [1, 0] {
            let done = world.clean(DUE)?;
            assert_eq!(done.kept.get(&Keep::Unknown), Some(&5), "{name}: {done:?}");
            assert_eq!(
                (done.deleted.len(), &done.failed),
                (deleted, &vec![]),
                "{name}"
            );
            let notes: Vec<_> = done.unknown.notes().collect();
            assert!(
                notes.len() == 1 && notes[0].ends_with(&format!(": {name}")),
                "{notes:?}"
            );
            assert!(!notes[0].contains("Not read"));
            before.retain(|id| !["claude:other", "t3:other"].contains(&id.as_str()));
            assert_eq!(world.originals()?, before, "{name}");
        }
    }
    Ok(())
}

#[test]
fn a_newer_database_of_t3_holds_all_of_its_threads() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    world.thread("other", None, json!({}))?;
    let newer = world.home().join(".t3/userdata/statev3.sqlite");
    fs::write(&newer, "")?;
    let before = world.originals()?;
    let done = world.clean(DUE)?;
    assert_eq!((done.deleted.len(), done.kept[&Keep::Unknown]), (0, 6));
    assert_eq!(world.originals()?, before);
    fs::remove_file(newer)?;
    assert_eq!(world.clean(DUE)?.deleted.len(), 2);
    Ok(())
}

#[test]
fn a_plan_is_saved_once_when_both_have_it_and_from_t3_when_only_t3_does() -> Result<()> {
    const PLAN: &str = "1. Take the bridge apart\n2. Build it again";
    for driver in ["claudeAgent", "antigravity"] {
        let world = World::new()?;
        world.thread("main", None, json!({}))?;
        world.ran("main", driver, CLAUDE)?;
        if driver == "claudeAgent" {
            let log = world.claude_log(CLAUDE, &["Make a plan"])?;
            let call = json!({ "type": "assistant", "timestamp": date(5), "message": {
                "role": "assistant", "content": [{ "type": "tool_use", "id": "toolu_1",
                    "name": "ExitPlanMode", "input": { "plan": PLAN } }] } });
            append(&log, &format!("{call}\n"))?;
        }
        let plan = json!({ "planId": "p1", "markdown": PLAN, "streaming": false,
            "nativeItemRef": { "driver": driver, "nativeId": "toolu_1" } });
        world.t3.execute(
            "INSERT INTO orchestration_v2_projection_turn_items VALUES
             ('i1', 'main', ?1, 5, 'proposed_plan', 'completed', ?2, ?3, NULL)",
            (format!("main{CLAUDE}"), date(5), plan.to_string()),
        )?;
        let done = world.clean(DUE)?;
        assert_eq!((done.deleted.len(), &done.failed), (1, &vec![]), "{done:?}");
        let saved = world.saved()?;
        let plans: Vec<_> = saved
            .values()
            .flat_map(|(_, all)| all)
            .filter(|e| e.text == PLAN)
            .collect();
        assert_eq!(plans.len(), 1, "{driver}: {plans:?}");
        assert_eq!(
            (plans[0].kind, 1 + plans[0].same_as.len()),
            (store::EntryKind::Plan, 1)
        );
    }
    Ok(())
}

#[test]
fn the_journal_of_a_workflow_holds_nothing() -> Result<()> {
    let world = World::new()?;
    let log = world.claude_log(CLAUDE, &["Run the workflow"])?;
    world.settled_log("claudeAgent", CLAUDE)?;
    let run = world
        .project()
        .join(CLAUDE)
        .join("subagents/workflows/wf_1");
    fs::create_dir_all(&run)?;
    let result = json!({ "type": "result", "agentId": "a1", "result": "Found two bugs" });
    fs::write(run.join("journal.jsonl"), format!("{result}\n"))?;
    let done = world.clean(DUE)?;
    assert_eq!((done.deleted.len(), done.unknown.notes().count()), (1, 0));
    assert!(!log.exists() && !run.exists(), "{done:?}");
    Ok(())
}

#[test]
fn copies_of_an_owned_session_follow_t3_even_when_their_text_differs() -> Result<()> {
    let world = World::new()?;
    world.settled_log("claudeAgent", CLAUDE)?;
    let first = world.claude_log(CLAUDE, &["In one"])?;
    let folder = world.home().join(".claude/projects/-moved");
    fs::create_dir_all(&folder)?;
    let second = folder.join(format!("{CLAUDE}.jsonl"));
    fs::write(&second, NEW_IN_CLAUDE)?;
    let done = world.clean(DUE)?;
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    assert!(!first.exists() && !second.exists());
    Ok(())
}

#[test]
fn a_thread_that_changes_while_others_are_deleted_stays() -> Result<()> {
    const OTHER: &str = "c1000000-0000-4000-8000-000000000002";
    let world = World::new()?;
    world.add_family()?;
    world.thread("other", None, json!({}))?;
    world.ran("other", "claudeAgent", OTHER)?;
    world.claude_log(OTHER, &["Said in the other thread"])?;
    world.record("2", OTHER, json!({ "isArchived": false }))?;
    let t3 = world.home().join(".t3/userdata/statev2.sqlite");
    let changed = Rc::new(std::cell::Cell::new(None));
    let seen = changed.clone();
    let deleters = around(&world, move |step| {
        if seen.get().is_some() || !step.starts_with("before t3:") {
            return;
        }
        let (thread, more, kept) = match step == "before t3:other" {
            true => (
                "codex-delegate",
                json!({ "settledOverride": "active" }),
                CLAUDE,
            ),
            false => (
                "other",
                json!({ "pinnedAt": "2026-12-01T10:00:00.000Z" }),
                OTHER,
            ),
        };
        let sql = "UPDATE orchestration_v2_projection_threads
                   SET payload_json = json_patch(payload_json, ?2) WHERE thread_id = ?1";
        let db = Connection::open(&t3).unwrap();
        db.execute(sql, (thread, more.to_string())).unwrap();
        seen.set(Some(kept));
    });
    let done = world.clean_with(DUE, deleters)?;
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    let kept = changed.get().expect("a thread was deleted");
    assert!(world.originals()?.contains(&format!("claude:{kept}")));
    let held = [Keep::Pinned, Keep::OpenInT3];
    assert!(
        held.iter().any(|keep| done.kept.contains_key(keep)),
        "{done:?}"
    );
    Ok(())
}

fn broken_delete(world: &World, app: App, says_so: bool) -> Vec<Box<dyn Deleter>> {
    struct Broken(App, bool);
    impl Deleter for Broken {
        fn store(&self) -> App {
            self.0
        }
        fn deleted_together_with(&self, id: &str, _: &There) -> Result<Vec<SourceId>> {
            Ok(vec![SourceId::new(self.0, id)])
        }
        fn size(&self, _: &str) -> Result<u64> {
            Ok(0)
        }
        fn delete(&self, _: &str) -> Result<()> {
            ensure!(self.1, "failed to delete session");
            Ok(())
        }
    }
    let mut deleters = delete::open(&world.home());
    deleters.retain(|d| d.store() != app);
    deleters.push(Box::new(Broken(app, says_so)));
    deleters
}

#[test]
fn a_delete_that_does_nothing_or_fails_is_not_believed() -> Result<()> {
    for says_so in [true, false] {
        let world = World::new()?;
        world.add_family()?;
        let done = world.clean_with(DUE, broken_delete(&world, App::OpenCode, says_so))?;
        assert_eq!(done.kept[&Keep::NotDeleted], 5);
        assert_eq!(done.failed.len(), 1);
        let db = Reader::open(&world.db())?;
        let session = db.source(&SourceId::new(App::OpenCode, "ses_1"))?.unwrap();
        assert_eq!(session.gone_at, None);
        assert_eq!(db.chat(session.chat)?.unwrap().deleted_at, None);
        drop(db);
        world.clean(DUE + DAY)?;
        assert!(FAMILY
            .iter()
            .all(|id| !world.originals().unwrap().contains(*id)));
    }
    Ok(())
}

#[test]
fn a_thread_stays_when_the_program_that_deletes_its_logs_is_stuck() -> Result<()> {
    struct Stuck(Box<dyn Deleter>);
    impl Deleter for Stuck {
        fn store(&self) -> App {
            self.0.store()
        }
        fn deleted_together_with(&self, id: &str, there: &There) -> Result<Vec<SourceId>> {
            self.0.deleted_together_with(id, there)
        }
        fn size(&self, id: &str) -> Result<u64> {
            self.0.size(id)
        }
        fn available(&self) -> Result<()> {
            bail!("stuck")
        }
        fn delete(&self, _: &str) -> Result<()> {
            panic!("it is stuck")
        }
    }
    let world = World::new()?;
    world.add_family()?;
    let before = world.originals()?;
    let deleters = delete::open(&world.home()).into_iter().map(|d| {
        if d.store() == App::OpenCode {
            Box::new(Stuck(d)) as _
        } else {
            d
        }
    });
    let done = world.clean_with(DUE, deleters.collect())?;
    assert_eq!(done.kept[&Keep::NotDeleted], 5);
    assert_eq!(world.originals()?, before);

    world.clean(DUE + DAY)?;
    let left = world.originals()?;
    assert!(FAMILY.iter().all(|id| !left.contains(*id)));
    Ok(())
}

#[test]
fn a_removed_delegate_does_not_orphan_the_live_parents_provider_children() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    world.save()?;
    delete::open(&world.home())[0].delete("codex-delegate")?;
    let done = world.clean(DUE)?;
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    Ok(())
}

#[test]
fn deleting_a_thread_by_hand_does_not_authorize_unchecked_children() -> Result<()> {
    for settled in [true, false] {
        let world = World::new()?;
        world.add_family()?;
        if !settled {
            world.set("main", json!({ "settledOverride": null }))?;
        }
        world.save()?;
        delete::open(&world.home())[0].delete("main")?;
        let originals = world.originals()?;
        let done = world.clean(DUE)?;
        let reason = if settled {
            Keep::UnclearLog
        } else {
            Keep::ThreadGone
        };
        assert_eq!(done.kept.get(&reason), Some(&5), "{done:?}");
        assert_eq!(world.originals()?, originals);
    }
    Ok(())
}

#[test]
fn a_compressed_claude_log_can_be_removed_by_id_without_decoding_it() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    world.ran("main", "claudeAgent", "second")?;
    let log = world.project().join("second.jsonl.zst");
    fs::write(&log, "not compressed")?;
    let done = world.clean(DUE)?;
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    assert!(!log.exists());
    Ok(())
}

type LineId<'a> = &'a str;
type CopiedFrom<'a> = (&'a str, LineId<'a>);
type Marked<'a> = (LineId<'a>, &'a str, Option<CopiedFrom<'a>>);

fn marked(lines: &[Marked]) -> Result<String> {
    let mut log = String::new();
    for (n, (id, text, from)) in lines.iter().enumerate() {
        let mut line: Value = serde_json::from_str(&claude_line_at(&date(n as i64 + 2), text))?;
        line["uuid"] = json!(id);
        if let Some((session, id)) = from {
            line["forkedFrom"] = json!({ "sessionId": session, "messageUuid": id });
        }
        log += &format!("{line}\n");
    }
    Ok(log)
}

impl World {
    fn marked_log(&self, id: &str, lines: &[Marked]) -> Result<()> {
        fs::create_dir_all(self.project())?;
        fs::write(self.project().join(format!("{id}.jsonl")), marked(lines)?)?;
        Ok(())
    }

    fn settled_log(&self, driver: &str, id: &str) -> Result<()> {
        self.thread(id, None, json!({}))?;
        self.ran(id, driver, id)
    }

    fn run_in(&self, thread: &str, session: &str) -> Result<()> {
        self.t3.execute(
            "INSERT INTO orchestration_v2_projection_run_attempts
             VALUES (?1 || ?2, ?1, 'claudeAgent', ?3)",
            (
                thread,
                session,
                json!({ "nativeThreadId": session }).to_string(),
            ),
        )?;
        Ok(())
    }
}

#[test]
fn a_claude_fork_needs_its_own_t3_owner_even_when_it_copies_messages() -> Result<()> {
    let w = World::new()?;
    w.marked_log("first", &[("a", "One", None)])?;
    w.marked_log("copy", &[("b", "Edited", Some(("first", "a")))])?;
    w.settled_log("claudeAgent", "copy")?;
    let done = w.clean(DUE)?;
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    let left = w.originals()?;
    assert!(left.contains("claude:first") && !left.contains("claude:copy"));
    Ok(())
}

#[test]
fn token_only_append_after_t3_holds_the_provider_log() -> Result<()> {
    let world = World::new()?;
    world.thread("main", None, json!({}))?;
    world.ran("main", "codex", CODEX)?;
    let log = world.codex_log(CODEX, &["Answer"], true)?;
    let path = log.clone();
    let deleters = around(&world, move |step| {
        if step == "after t3:main" {
            let usage = json!({"type":"event_msg","timestamp":date(3),"payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":300,"cached_input_tokens":100,"output_tokens":1}}}});
            append(&path, &format!("{usage}\n")).unwrap();
        }
    });
    let done = world.clean_with(DUE, deleters)?;
    assert!(
        log.exists() && done.kept.contains_key(&Keep::News),
        "{done:?}"
    );
    world.clean(DUE + DAY)?;
    assert!(!log.exists());
    Ok(())
}

#[test]
fn multiple_claude_sessions_need_no_message_id_matching() -> Result<()> {
    for (id, text) in [("a1", "One"), ("a1", "/tidy One"), ("a9", "One")] {
        let world = World::new()?;
        world.marked_log("first", &[("a1", "One", None)])?;
        let copied = ("b1", text, Some(("first", id)));
        world.marked_log("copy", &[copied, ("b2", "Only in the copy", None)])?;
        let copied = ("c1", text, Some(("copy", "b1")));
        world.marked_log("second", &[copied, ("c2", "Only in the second", None)])?;
        world.settled_log("claudeAgent", "copy")?;
        world.settled_log("claudeAgent", "second")?;
        world.save()?;
        let preview = report(&world.home(), &Reader::open(&world.db())?, DUE, None)?;
        assert_eq!(preview.deleted.len(), 2, "{preview:?}");
        let done = world.clean(DUE)?;
        assert_eq!(done.deleted.len(), 2, "{done:?}");
        let there = world.originals()?;
        assert!(there.contains("claude:first"));
        assert!(!there.contains("claude:second"));
        assert!(!there.contains("claude:copy"));
    }
    Ok(())
}

#[test]
fn a_handoff_at_the_maximum_timestamp_keeps_the_whole_family() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    let text = "Context handoff (full_thread_summary):\nProvider context handoff. \
                Thread: open. From the other chat";
    world.opencode.execute(
        "INSERT INTO session_message VALUES ('handoff', 'ses_1', 'user', 1, ?1, ?1, ?2)",
        (i64::MAX, json!({ "text": text }).to_string()),
    )?;
    let before = world.originals()?;
    let done = world.clean(DUE)?;
    assert!(done.kept.contains_key(&Keep::Waiting), "{done:?}");
    assert_eq!(world.originals()?, before);
    Ok(())
}

#[test]
fn missing_attempt_id_holds_owner_and_only_that_driver() -> Result<()> {
    for evidence in [
        json!({"status":"completed"}),
        json!({"status":"cancelled","startedAt":date(1),"nativeThreadId":"  "}),
        json!({"providerTurnId":"turn"}),
    ] {
        let world = World::new()?;
        world.thread("owner", None, json!({}))?;
        world.ran("owner", "claudeAgent", "now")?;
        let current = world.claude_log("now", &["Later"])?;
        world.thread("other", None, json!({}))?;
        world.ran("other", "claudeAgent", "before")?;
        let old = world.claude_log("before", &["Earlier"])?;
        world.thread("independent", None, json!({}))?;
        world.ran("independent", "codex", CODEX)?;
        let unrelated = world.codex_log(CODEX, &["Unrelated"], false)?;
        let attempt = with(json!({"providerThreadId":"ownernow"}), evidence);
        world.t3.execute(
            "INSERT INTO orchestration_v2_projection_run_attempts VALUES ('a','owner','work',?1)",
            [attempt.to_string()],
        )?;
        world.save()?;
        let preview = report(&world.home(), &Reader::open(&world.db())?, DUE, None)?;
        let done = world.clean(DUE)?;
        assert!(
            current.exists() && old.exists() && !unrelated.exists(),
            "{attempt} {done:?}"
        );
        assert!(world.originals()?.contains("t3:owner"));
        for result in [preview, done] {
            assert!(
                result
                    .notes
                    .iter()
                    .any(|n| n.contains("owner") && n.contains("claude")),
                "{result:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn missing_attempt_id_ignores_only_confirmed_pre_turn_commands() -> Result<()> {
    for (signal, kind, status, turn, held) in [
        (
            "background-compaction",
            "compaction",
            "completed",
            None,
            false,
        ),
        ("compaction", "compaction", "completed", None, true),
        (
            "background-compaction",
            "compaction",
            "completed",
            Some("turn"),
            true,
        ),
        (
            "provider-sign-out",
            "command_execution",
            "completed",
            None,
            false,
        ),
        ("provider-sign-out", "error", "failed", None, false),
        ("empty-compaction", "error", "failed", None, false),
        ("empty-compaction", "compaction", "failed", None, false),
        (
            "removed-worktree-compaction",
            "error",
            "failed",
            None,
            false,
        ),
        ("empty-compaction", "compaction", "completed", None, true),
        (
            "provider-sign-out",
            "command_execution",
            "completed",
            Some("turn"),
            true,
        ),
        ("provider-turn-start-failure", "error", "failed", None, true),
    ] {
        let world = World::new()?;
        world.thread("main", None, json!({}))?;
        world.ran("main", "claudeAgent", "now")?;
        world.thread("other", None, json!({}))?;
        world.ran("other", "claudeAgent", "other")?;
        let log = world.claude_log("other", &["Unrelated"])?;
        let target = if signal == "provider-sign-out" {
            world.ran("main", "codex", "previous")?;
            "mainprevious"
        } else {
            "mainnow"
        };
        let attempt = json!({"providerThreadId":"mainnow","runId":"r","rootNodeId":"n",
            "status":status,"startedAt":date(1),"completedAt":date(1),"providerTurnId":turn});
        world.t3.execute(
            "INSERT INTO orchestration_v2_projection_run_attempts VALUES ('a','main','work',?1)",
            [attempt.to_string()],
        )?;
        world.t3.execute(
            "INSERT INTO orchestration_v2_projection_turn_items VALUES
             (?1,'main',?2,1,?3,?4,?5,?6,NULL)",
            (
                format!("turn-item:run:r:signal:{signal}"),
                target,
                kind,
                status,
                date(1),
                json!({"runId":"r","nodeId":"n","input":"/logout","failure":{"message":"Failed"}})
                    .to_string(),
            ),
        )?;
        let done = world.clean(DUE)?;
        assert_eq!(
            log.exists(),
            held,
            "{signal} {kind} {status} {turn:?} {done:?}"
        );
    }
    Ok(())
}

#[test]
fn missing_attempt_id_ignores_deleted_owners_and_unstarted_attempts() -> Result<()> {
    let world = World::new()?;
    world.thread("gone", None, json!({}))?;
    world.thread("main", None, json!({}))?;
    world.ran("main", "claudeAgent", "now")?;
    let log = world.claude_log("now", &["Later"])?;
    world.t3.execute_batch(
        r#"UPDATE orchestration_v2_projection_threads SET deleted_at='gone' WHERE thread_id='gone';
           INSERT INTO orchestration_v2_projection_run_attempts VALUES
           ('a','gone','claudeAgent','{"status":"completed"}'),
           ('b','main','claudeAgent','{"status":"cancelled","startedAt":null}'),
           ('c','main','pi','{"status":"completed","providerThreadId":"pi"}');
           INSERT INTO orchestration_v2_projection_provider_threads VALUES
           ('pi','main','{"driver":"pi"}','pi','idle'),
           ('unused','main','{}','claudeAgent','idle');"#,
    )?;
    let done = world.clean(DUE)?;
    assert!(!log.exists(), "{done:?}");
    Ok(())
}

#[test]
fn missing_attempt_id_holds_owner_without_a_current_log() -> Result<()> {
    let world = World::new()?;
    world.thread("owner", None, json!({}))?;
    world.t3.execute_batch(
        r#"INSERT INTO orchestration_v2_projection_run_attempts VALUES
           ('a','owner','opencode','{"status":"completed"}');"#,
    )?;
    let done = world.clean(DUE)?;
    assert!(world.originals()?.contains("t3:owner"), "{done:?}");
    Ok(())
}

#[test]
fn historical_attempt_protects_a_log_claimed_by_another_thread() -> Result<()> {
    for (instance, provider_thread) in [
        ("work", "opennow"),
        ("work", "missing"),
        ("codex", "opennow"),
    ] {
        let world = World::new()?;
        world.ran("open", "claudeAgent", "now")?;
        world.thread("import", None, json!({}))?;
        world.ran("import", "claudeAgent", "before")?;
        let old = world.claude_log("before", &["Earlier"])?;
        let attempt = json!({"providerThreadId":provider_thread,"nativeThreadId":"before"});
        world.t3.execute(
            "INSERT INTO orchestration_v2_projection_run_attempts VALUES ('a','open',?1,?2)",
            (instance, attempt.to_string()),
        )?;
        let done = world.clean(DUE)?;
        assert!(old.exists(), "{instance} {provider_thread} {done:?}");
    }
    Ok(())
}

#[test]
fn historical_attempt_with_conflicting_drivers_holds_without_joining() -> Result<()> {
    let world = World::new()?;
    world.thread("main", None, json!({}))?;
    world.ran("main", "codex", "now")?;
    world.claude_log("before", &["Earlier"])?;
    let attempt = json!({"providerThreadId":"mainnow","nativeThreadId":"before"});
    world.t3.execute(
        "INSERT INTO orchestration_v2_projection_run_attempts VALUES ('a','main','claudeAgent',?1)",
        [attempt.to_string()],
    )?;
    world.save()?;
    assert!(world.saved()?.contains_key("claude:before"));
    let done = world.clean(DUE)?;
    assert!(done.kept.contains_key(&Keep::UnclearLog), "{done:?}");
    assert!(world.originals()?.contains("t3:main"));
    Ok(())
}

#[test]
fn historical_attempt_goes_with_its_settled_thread() -> Result<()> {
    let world = World::new()?;
    world.thread("main", None, json!({}))?;
    world.ran("main", "claudeAgent", "now")?;
    let old = world.claude_log("before", &["Earlier"])?;
    let current = world.claude_log("now", &["Later"])?;
    let attempt = json!({"providerThreadId":"mainnow","nativeThreadId":"before"});
    world.t3.execute(
        "INSERT INTO orchestration_v2_projection_run_attempts VALUES ('a','main','work',?1)",
        [attempt.to_string()],
    )?;
    world.save()?;
    assert!(world
        .saved()?
        .contains_key("claude:before claude:now t3:main"));
    let done = world.clean(DUE)?;
    assert!(!old.exists() && !current.exists(), "{done:?}");
    Ok(())
}

fn claude_fork_pair(world: &World) -> Result<(PathBuf, PathBuf)> {
    world.thread("main", None, json!({}))?;
    world.ran("main", "claudeAgent", "original")?;
    let original = world.claude_log("original", &[])?;
    let message = json!({
        "sessionId": "original", "entrypoint": "t3-code", "type": "user",
        "uuid": "first", "parentUuid": null, "message": {"content": "Asked in main"},
        "requestSessionId": "original"
    });
    writeln!(File::create(&original)?, "{message}")?;
    let copy = with(
        message,
        json!({
            "sessionId": "exact", "uuid": "copy",
            "forkedFrom": {"sessionId": "original", "messageUuid": "first"}
        }),
    );
    let exact = world.claude_log("exact", &[])?;
    writeln!(File::create(&exact)?, "{copy}")?;
    File::open(&exact)?.set_modified(SystemTime::UNIX_EPOCH)?;
    Ok((original, exact))
}

#[test]
fn a_claude_fork_reports_a_hold_on_its_parent_before_comparing() -> Result<()> {
    let world = World::new()?;
    let (_, copy) = claude_fork_pair(&world)?;
    let title = json!({"type":"custom-title","customTitle":"My copy"});
    fs::write(&copy, format!("{title}\n{}", fs::read_to_string(&copy)?))?;
    world.save()?;
    let db = Reader::open(&world.db())?;
    let early = report(&world.home(), &db, DUE - 1, None)?;
    assert_eq!(early.kept.get(&Keep::Waiting), Some(&2), "{early:?}");
    let due = report(&world.home(), &db, DUE, None)?;
    assert_eq!(due.kept.get(&Keep::ClaudeFork), Some(&1), "{due:?}");
    assert!(copy.exists());
    Ok(())
}

#[test]
fn a_recent_claude_fork_and_its_original_wait_together() -> Result<()> {
    let world = World::new()?;
    let (original, copy) = claude_fork_pair(&world)?;
    let modified =
        SystemTime::UNIX_EPOCH + std::time::Duration::from_millis((FINISHED + DAY) as u64);
    File::open(&copy)?.set_modified(modified)?;
    world.save()?;
    let config = Config::default();
    let only = [SourceId::new(App::T3, "main")];
    let mut db = Writer::open(&world.db())?;
    let early = DUE + DAY - 1;
    let preview = report_only(&world.home(), &db, early, None, &only, &config)?;
    assert_eq!(preview.kept.get(&Keep::Waiting), Some(&2), "{preview:?}");
    assert!(
        run_only(&world.home(), &mut db, early, None, &only, &config)?
            .1
            .deleted
            .is_empty()
    );
    assert!(original.exists() && copy.exists());
    let (_, done) = run_only(&world.home(), &mut db, early + 1, None, &only, &config)?;
    assert!(!original.exists() && !copy.exists(), "{done:?}");
    assert!(world.originals()?.contains("t3:main"));
    Ok(())
}

#[test]
fn an_interrupted_t3_delete_cannot_strand_a_verified_claude_fork() -> Result<()> {
    let world = World::new()?;
    let (original, copy) = claude_fork_pair(&world)?;
    let stopped = world.clean_with(DUE, broken_delete(&world, App::T3, false))?;
    assert!(!copy.exists() && original.exists(), "{stopped:?}");
    assert!(world.originals()?.contains("t3:main"));
    let retried = world.clean(DUE + DAY)?;
    assert!(
        !original.exists() && !world.originals()?.contains("t3:main"),
        "{retried:?}"
    );
    Ok(())
}

#[test]
fn a_claude_fork_extended_after_verification_stays() -> Result<()> {
    let world = World::new()?;
    let (original, exact) = claude_fork_pair(&world)?;
    world.record("1", "original", json!({"isArchived": false}))?;
    let path = exact.clone();
    let deleters = around(&world, move |step| {
        if step == "after archive" {
            append(&path, &claude_lines(&["Later work"])).unwrap();
        }
    });
    let done = world.clean_with(DUE, deleters)?;
    assert!(done.kept.contains_key(&Keep::News), "{done:?}");
    assert!(world.originals()?.contains("t3:main"));
    assert!(original.exists() && fs::read_to_string(exact)?.contains("Later work"));
    Ok(())
}

#[test]
fn only_a_verified_claude_fork_goes_with_its_t3_parent() -> Result<()> {
    let world = World::new()?;
    let (original, exact) = claude_fork_pair(&world)?;
    let copy: Value = serde_json::from_slice(&fs::read(&exact)?)?;
    let fork = |id: &str| with(copy.clone(), json!({"sessionId": id}));
    let write = |id: &str, row: Value| -> Result<PathBuf> {
        let path = world.claude_log(id, &[])?;
        writeln!(File::create(&path)?, "{row}")?;
        Ok(path)
    };
    let mut edited = fork("edited");
    edited["message"]["content"] = json!("New question");
    let edited = write("edited", edited)?;
    let extended = write("extended", fork("extended"))?;
    append(&extended, &claude_lines(&["Later work"]))?;
    let cut = write("cut", fork("cut"))?;
    append(&cut, "{")?;
    let side = write("side", fork("side"))?;
    fs::create_dir(world.project().join("side"))?;
    fs::write(world.project().join("side/note"), "Unique attachment")?;
    let standalone = world.claude_log("standalone", &["Asked in main"])?;
    world.save()?;
    assert!(world.clean(DUE - 1)?.deleted.is_empty());
    let db = Reader::open(&world.db())?;
    let only = [SourceId::new(App::Claude, "exact")];
    let limited = report_only(&world.home(), &db, DUE, None, &only, &Config::default())?;
    assert!(limited.deleted.is_empty(), "{limited:?}");
    let only = [SourceId::new(App::Claude, "standalone")];
    let direct = report_only(&world.home(), &db, DUE, None, &only, &Config::default())?;
    assert_eq!(direct.kept[&Keep::OutsideT3], 1);
    let preview = report(&world.home(), &db, DUE, None)?;
    assert_eq!(preview.kept[&Keep::ClaudeFork], 4);
    assert_eq!(preview.deleted[0].sessions, 2, "{preview:?}");
    assert!(exact.exists() && original.exists());
    let done = world.clean(DUE)?;
    assert!(done.failed.is_empty(), "{done:?}");
    assert!(!exact.exists() && !original.exists(), "{done:?}");
    for kept in [edited, extended, cut, side, standalone] {
        assert!(kept.exists(), "{kept:?}");
    }
    Ok(())
}

#[test]
fn a_compacted_thread_goes_with_every_session_named_by_t3() -> Result<()> {
    let compaction = |title: &str| {
        let title = json!({ "type": "custom-title", "customTitle": title });
        format!("{title}\n")
    };
    let world = World::new()?;
    world.thread("main", None, json!({}))?;
    world.ran("main", "claudeAgent", "now")?;
    world.run_in("main", "before")?;
    world.run_in("main", "now")?;
    world.marked_log("before", &[("a1", "One", None)])?;
    let copied = ("b1", "One", Some(("before", "a1")));
    world.marked_log("now", &[copied, ("b2", "Two", None)])?;
    let copied = ("c1", "One", Some(("now", "b1")));
    let unused = marked(&[copied, ("c2", "A summary", None)])?;
    for (id, title) in [
        ("unused", "T3 Code (background compaction)"),
        ("own", "Mine"),
    ] {
        let log = world.project().join(format!("{id}.jsonl"));
        fs::write(log, compaction(title) + &unused)?;
    }
    world.save()?;
    let saved = world.saved()?;
    assert!(
        saved.contains_key("claude:before claude:now t3:main"),
        "{saved:?}"
    );

    world.set("main", json!({ "settledOverride": "active" }))?;
    assert_eq!(world.clean(DUE)?.deleted.len(), 0);
    world.set("main", json!({ "settledOverride": "settled" }))?;
    let done = world.clean(DUE)?;
    assert_eq!(
        (done.deleted.len(), done.deleted[0].chats),
        (1, 1),
        "{done:?}"
    );
    let there = world.originals()?;
    for (id, stays) in [
        ("before", false),
        ("now", false),
        ("unused", true),
        ("own", true),
    ] {
        assert_eq!(there.contains(&format!("claude:{id}")), stays, "{id}");
    }
    let saved = world.saved()?;
    let (deleted, entries) = &saved["claude:unused"];
    assert!(!*deleted && entries.is_empty(), "{entries:?}");
    Ok(())
}

#[test]
fn a_chat_that_quotes_a_report_or_itself_goes_the_first_night() -> Result<()> {
    let report = "There is an issue with the selected model. It may not exist or you may not have \
                  access to it, so nothing was done.";
    let said = "Good question, and it decides whether the comparison meant anything. I will read \
                the exact prompts first.";
    let agent = |text: &str| {
        let message = json!({ "content": [{ "type": "text", "text": text }] });
        json!({ "type": "assistant", "timestamp": date(1), "message": message })
    };
    let world = World::new()?;
    world.add_family()?;
    let log = world.project().join(format!("{CLAUDE}.jsonl"));
    let beside = world
        .project()
        .join(CLAUDE)
        .join("subagents/agent-a1.jsonl");
    append(&beside, &format!("{}\n", agent(report)))?;
    let mut own = agent(said);
    own["uuid"] = json!("own");
    append(&log, &format!("{own}\n"))?;
    let notice = format!("<task-notification>One: {report}\nTwo: {report}\nThree: {report}");
    append(&log, &claude_line_at(&date(5), &notice))?;
    let summary =
        "This session is being continued from a previous conversation. I had told the user";
    append(
        &log,
        &claude_line_at(&date(6), &format!("{summary} \"{said}\"")),
    )?;
    let mut copied = own.clone();
    copied["uuid"] = json!("copy");
    copied["forkedFrom"] = json!({ "sessionId": CLAUDE, "messageUuid": "own" });
    let title = json!({ "type": "custom-title", "customTitle": "T3 Code (background compaction)" });
    let copy = format!(
        "{title}\n{copied}\n{}",
        claude_line_at(&date(7), "A summary")
    );
    fs::write(world.project().join("copy.jsonl"), copy)?;

    for _ in 0..3 {
        world.save()?;
    }
    let done = world.clean(DUE)?;
    assert_eq!(
        (done.deleted.len(), &done.failed[..]),
        (1, &[][..]),
        "{done:?}"
    );
    let saved = world.saved()?;
    let name = format!("claude:{CLAUDE} t3:main");
    let texts: Vec<_> = saved[&name].1.iter().map(|e| &*e.text).collect();
    assert_eq!(texts, ["Asked in main"]);
    Ok(())
}

#[test]
fn a_recognized_fragment_does_not_enter_the_archive() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    let log = world.project().join(format!("{CLAUDE}.jsonl"));
    let half = "{\"type\": \"user\", \"message\": {\"content\": \"Never all writ";
    append(&log, &format!("{half}\n{half}"))?;
    append(&log, &claude_line_at(&date(5), "Behind the half"))?;
    let done = world.clean(DUE)?;
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    let saved = world.saved()?;
    let texts: Vec<_> = saved.values().flat_map(|(_, all)| all).collect();
    let texts: Vec<_> = texts.iter().map(|e| &*e.text).collect();
    assert!(!texts.contains(&"Behind the half"), "{texts:?}");
    let halves = texts.iter().filter(|t| t.ends_with(half)).count();
    assert_eq!(halves, 0);
    Ok(())
}

#[test]
fn a_compaction_keeps_the_original_t3_prompt_once() -> Result<()> {
    let world = World::new()?;
    world.thread("main", None, json!({}))?;
    world.ran("main", "claudeAgent", "before")?;
    world.marked_log(
        "before",
        &[("a1", "Asked in main", None), ("a2", "Two", None)],
    )?;
    world.save()?;
    world.ran("main", "claudeAgent", "now")?;
    let first = ("b1", "Asked in main", Some(("before", "a1")));
    let second = ("b2", "Two", Some(("before", "a2")));
    world.marked_log("now", &[first, second, ("b3", "Three", None)])?;
    assert_eq!(world.clean(DUE)?.deleted.len(), 1);
    let saved = world.saved()?;
    let (deleted, entries) = &saved["claude:before claude:now t3:main"];
    let texts: Vec<_> = entries.iter().map(|e| &*e.text).collect();
    assert!(deleted);
    assert_eq!(texts, ["Asked in main"]);
    Ok(())
}

#[test]
fn a_compaction_copy_that_is_in_use_does_not_go_with_the_first_chat() -> Result<()> {
    for title in ["T3 Code (background compaction)", "Mine"] {
        let world = World::new()?;
        world.thread("main", None, json!({}))?;
        world.ran("main", "claudeAgent", "now")?;
        world.marked_log("now", &[("a1", "Asked in main", None)])?;
        let log = world.project().join("copy.jsonl");
        let title_line = |title: &str| {
            let title = json!({ "type": "custom-title", "customTitle": title });
            format!("{title}\n")
        };
        let copied = ("b1", "Asked in main", Some(("now", "a1")));
        let unused = marked(&[copied, ("b2", "A summary", None)])?;
        fs::write(
            &log,
            title_line("T3 Code (background compaction)") + &unused,
        )?;
        world.save()?;
        let answer = json!({
            "type": "assistant", "uuid": "b3", "timestamp": date(5),
            "message": { "id": "m1", "role": "assistant", "model": "claude",
                         "content": [{ "type": "text", "text": "An answer" }],
                         "usage": { "input_tokens": 1, "output_tokens": 1 } },
        });
        append(&log, &format!("{answer}\n{}", title_line(title)))?;
        let done = world.clean(DUE)?;
        assert_eq!(
            (done.deleted.len(), done.deleted[0].chats),
            (1, 1),
            "{done:?}"
        );
        assert!(world.originals()?.contains("claude:copy"));
    }
    Ok(())
}

#[test]
fn nothing_is_deleted_when_an_app_can_not_be_asked() -> Result<()> {
    type Change = fn(&World) -> Result<()>;
    let cases: [(&str, Change); 5] = [
        ("T3 is missing", |w| {
            Ok(fs::remove_file(
                w.home().join(".t3/userdata/statev2.sqlite"),
            )?)
        }),
        ("T3 has other tables", |w| {
            Ok(w.t3.execute_batch("DROP TABLE scheduled_tasks")?)
        }),
        ("Codex's list, which has what is pinned, is missing", |w| {
            Ok(fs::remove_file(w.home().join(".codex/state_5.sqlite"))?)
        }),
        ("a record of the Claude app is cut off", |w| {
            let record = w.record("5", "x", json!({}))?;
            Ok(fs::write(record, "{\"cliSess")?)
        }),
        ("what Claude has open can't be read", |w| {
            running(w, 1, "x")?;
            let name = format!(".claude/sessions/{}.json", std::process::id());
            Ok(fs::write(w.home().join(name), "")?)
        }),
    ];
    for (what, change) in cases {
        let world = World::new()?;
        world.add_family()?;
        world.save()?;
        change(&world)?;
        let before = world.files()?;
        let mut db = Writer::open(&world.db())?;
        assert!(run(&world.home(), &mut db, DUE, None).is_err(), "{what}");
        assert_eq!(world.files()?, before, "{what}");
    }
    Ok(())
}

#[test]
fn only_the_chosen_chat_goes() -> Result<()> {
    let world = World::new()?;
    for name in ["due0", "due1", "due2"] {
        world.claude_log(name, &["word"])?;
        world.settled_log("claudeAgent", name)?;
    }
    world.save()?;
    let only = [SourceId::new(App::Claude, "due1")];
    let report = report_only(
        &world.home(),
        &Reader::open(&world.db())?,
        DUE,
        None,
        &only,
        &combined_config(),
    )?;
    let mut db = Writer::open(&world.db())?;
    let (_, done) = run_only(&world.home(), &mut db, DUE, None, &only, &combined_config())?;
    for done in [&report, &done] {
        assert_eq!((done.deleted.len(), done.kept.len()), (1, 0), "{done:?}");
    }
    let left = world.originals()?;
    assert!(left.contains("claude:due0") && left.contains("claude:due2"));
    assert!(!left.contains("claude:due1"));
    Ok(())
}

#[test]
fn no_more_than_at_most_go_and_the_largest_go_first() -> Result<()> {
    let world = World::new()?;
    let add = |name: &str, size: usize| -> Result<()> {
        world.claude_log(name, &[&"word ".repeat(size)])?;
        world.settled_log("claudeAgent", name)
    };
    for (n, size) in [300, 100, 500, 200, 400].into_iter().enumerate() {
        add(&format!("due{n}"), size)?;
    }
    world.save()?;
    let titles =
        |done: &Cleaned| -> Vec<u64> { done.deleted.iter().map(|d| d.in_files / 500).collect() };
    let before = world.originals()?;
    let db = Reader::open(&world.db())?;
    let report = report(&world.home(), &db, DUE, Some(2))?;
    drop(db);
    assert_eq!(world.originals()?, before);

    let mut db = Writer::open(&world.db())?;
    let mut clean = |at_most| run(&world.home(), &mut db, DUE, at_most);
    let (_, done) = clean(Some(2))?;
    for done in [&report, &done] {
        assert_eq!((titles(done), done.left), (vec![5, 4], 3), "{done:?}");
        assert_eq!(done.kept[&Keep::NextRun], 3);
    }
    let gone =
        |n: u32| Ok::<_, anyhow::Error>(!world.originals()?.contains(&format!("claude:due{n}")));
    assert!(gone(2)? && gone(4)? && !gone(0)? && !gone(1)? && !gone(3)?);
    assert_eq!(clean(Some(0))?.1.left, 3);
    let (_, done) = clean(None)?;
    assert_eq!((done.deleted.len(), done.left), (3, 0));
    assert!(gone(0)? && gone(1)? && gone(3)?);
    Ok(())
}

#[test]
fn a_deletion_that_fails_counts_toward_at_most() -> Result<()> {
    for (broken, removed) in [(App::OpenCode, 1), (App::T3, 0)] {
        let world = World::new()?;
        let sessions = ["ses_a", "ses_b", "ses_c"];
        for id in sessions {
            world.session(id, None, &["Said in the session"])?;
            world.settled_log("opencode", id)?;
        }
        let threads = || -> Result<usize> {
            let left = world.originals()?;
            Ok(left.iter().filter(|id| id.starts_with("t3:")).count())
        };
        let before = threads()?;
        let (_, done) = run_with(
            &world.home(),
            &mut Writer::open(&world.db())?,
            DUE,
            Some(1),
            &[],
            broken_delete(&world, broken, false),
            &combined_config(),
        )?;
        assert_eq!(done.failed.len(), 1, "{broken}: {done:?}");
        assert_eq!(before - threads()?, removed, "{broken}: {done:?}");
        assert_eq!(done.partial_threads, removed, "{done:?}");
        assert_eq!((done.deleted.len(), done.left), (0, 2), "{done:?}");

        let retry = world.clean(DUE + DAY)?;
        assert_eq!(retry.partial_threads, 0);
        assert_eq!(
            retry.deleted.iter().map(|f| f.threads).sum::<usize>(),
            3 - removed
        );
        let left = world.originals()?;
        for id in sessions {
            assert!(!left.contains(&format!("opencode:{id}")), "{left:?}");
        }
        assert_eq!(before - threads()?, 3);
    }
    Ok(())
}

#[test]
fn codex_revisions_stay_even_when_only_one_original_is_selected() -> Result<()> {
    let world = World::new()?;
    world.settled_log("codex", CODEX)?;
    let root = world.codex_log(CODEX, &["Before"], true)?;
    let older = CODEX.replace("01a", "01b");
    let latest = CODEX.replace("01a", "01c");
    let path = |id| root.with_file_name(format!("rollout-2026-12-01T11-00-00-{CODEX}_{id}.jsonl"));
    let compressed = path(&older).with_extension("jsonl.zst");
    fs::write(&compressed, zstd::encode_all(File::open(&root)?, 1)?)?;
    fs::copy(&root, path(&latest))?;
    world.codex.execute(
        "UPDATE threads SET rollout_path = ? WHERE id = ?",
        (path(&latest).to_str(), CODEX),
    )?;
    world.save()?;
    let mut db = Writer::open(&world.db())?;
    for id in [CODEX, &older, &latest] {
        let only = [SourceId::new(App::Codex, id)];
        let report = report_only(&world.home(), &db, DUE, None, &only, &combined_config())?;
        assert_eq!(report.kept.values().sum::<usize>(), 1, "{report:?}");
        let (_, done) = run_only(&world.home(), &mut db, DUE, None, &only, &combined_config())?;
        assert!(
            done.deleted.is_empty() && done.failed.is_empty(),
            "{done:?}"
        );
    }
    assert!(root.exists() && compressed.exists() && path(&latest).exists());
    Ok(())
}

#[test]
fn codex_revision_on_disk_holds_the_whole_t3_family_before_archive() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    let revision = CODEX.replace("01a", "01b");
    let folder = world.home().join(".codex/archived_sessions");
    fs::create_dir_all(&folder)?;
    let path = folder.join(format!(
        "rollout-2026-12-01T11-00-00-{CODEX}_{revision}.jsonl"
    ));
    let root = world.codex_log(CODEX, &["Before"], false)?;
    fs::copy(&root, path)?;
    let before = world.originals()?;
    let done = world.clean(DUE)?;
    assert!(
        done.archived.is_empty() && done.deleted.is_empty(),
        "{done:?}"
    );
    assert_eq!(world.originals()?, before);
    assert!(root.exists());
    Ok(())
}

#[test]
fn codex_revision_after_selection_stops_deletion() -> Result<()> {
    for in_state in [true, false] {
        let world = World::new()?;
        world.settled_log("codex", CODEX)?;
        let root = world.codex_log(CODEX, &["Before"], true)?;
        world.save()?;
        let mut db = Writer::open(&world.db())?;
        let home = world.home();
        let stores = extract::open(&home)?;
        let config = combined_config();
        let mut clean = Clean::new(
            &home,
            &stores,
            delete::open(&home),
            &db,
            DUE,
            &config,
            Selection::default(),
        )?;
        let mut families = families(&db, &mut Cleaned::default())?;
        chosen(
            &mut families,
            &[SourceId::new(App::Codex, CODEX)],
            config.delete,
        );
        let group = clean.groups(&families).pop().unwrap();
        let plan = clean
            .plan(&db, &group, &mut Cleaned::default(), None)
            .unwrap();
        let revision = CODEX.replace("01a", "01b");
        let path = root.with_file_name(format!(
            "rollout-2026-12-01T11-00-00-{CODEX}_{revision}.jsonl"
        ));
        if in_state {
            world.codex.execute(
                "UPDATE threads SET rollout_path = ? WHERE id = ?",
                (path.to_str(), CODEX),
            )?;
        } else {
            fs::copy(&root, path)?;
        }
        let result = clean.clean(&mut db, &group, &plan, &mut vec![]);
        assert!(result.is_err() && root.exists(), "{result:?}");
    }
    Ok(())
}

#[test]
fn codex_revision_without_root_and_fork_using_its_history_stay() -> Result<()> {
    let world = World::new()?;
    let revision = CODEX.replace("01a", "01b");
    let before = world.codex_log(CODEX, &["Before"], true)?;
    let path = before.with_file_name(format!(
        "rollout-2026-12-01T11-00-00-{CODEX}_{revision}.jsonl"
    ));
    fs::rename(before, &path)?;
    let fork = world.codex_log(&CODEX.replace("01a", "01d"), &["Fork"], true)?;
    let log = fs::read_to_string(&fork)?;
    let (first, rest) = log.split_once('\n').unwrap();
    let mut meta: Value = serde_json::from_str(first)?;
    meta["payload"]["forked_from_id"] = json!(CODEX);
    meta["payload"]["history_base"] = json!({"thread_id": revision});
    fs::write(&fork, format!("{meta}\n{rest}"))?;
    let mut db = Writer::open(&world.db())?;
    let (saved, done) = run_with(
        &world.home(),
        &mut db,
        DUE + 10 * DAY,
        None,
        &[],
        delete::open(&world.home()),
        &combined_config(),
    )?;
    assert!(saved.failed.is_empty(), "{saved:?}");
    assert!(
        done.deleted.is_empty() && fork.exists() && path.exists(),
        "{done:?}"
    );
    Ok(())
}

#[test]
fn codex_revision_after_selection_prevents_archiving_other_apps() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    world.save()?;
    let home = world.home();
    let stores = extract::open(&home)?;
    let mut db = Writer::open(&world.db())?;
    let config = combined_config();
    let mut clean = Clean::new(
        &home,
        &stores,
        delete::open(&home),
        &db,
        DUE,
        &config,
        Selection::default(),
    )?;
    let mut done = Cleaned::default();
    let mut families = families(&db, &mut done)?;
    chosen(
        &mut families,
        &[SourceId::new(App::Codex, CODEX)],
        config.delete,
    );
    let group = clean.groups(&families).pop().unwrap();
    let mut plan = clean.plan(&db, &group, &mut done, None).unwrap();
    assert!(!plan.archive.is_empty());
    let root = Path::new(&clean.there[&SourceId::new(App::Codex, CODEX)].location);
    let revision = CODEX.replace("01a", "01b");
    let name = format!("rollout-2026-12-01T11-00-00-{CODEX}_{revision}.jsonl");
    fs::copy(root, root.with_file_name(name))?;
    assert!(clean
        .archive(&mut db, &group, &mut plan, &mut done)
        .is_err());
    assert!(done.archived.is_empty(), "{done:?}");
    Ok(())
}

#[test]
fn a_detached_claude_question_with_only_an_inherited_flag_stays() -> Result<()> {
    let world = World::new()?;
    let log = world.claude_log("side", &["Still live"])?;
    let record = world.record(
        "side",
        "side",
        json!({
            "spawnedFrom": {"sessionId": "old", "btw": true},
            "lineageDetached": true, "isArchived": true
        }),
    )?;
    File::open(&record)?.set_modified(std::time::SystemTime::UNIX_EPOCH)?;
    let done = world.clean(DUE)?;
    assert!(
        done.deleted.is_empty() && log.exists() && record.exists(),
        "{done:?}"
    );
    Ok(())
}

#[test]
fn a_detached_claude_question_is_not_marked_during_archive() -> Result<()> {
    let world = World::new()?;
    world.thread("side", None, json!({}))?;
    world.ran("side", "claudeAgent", "side")?;
    world.record(
        "parent",
        "parent",
        json!({
            "sessionId": "parent", "isArchived": true, "archiveSetAtMs": FINISHED
        }),
    )?;
    let log = world.claude_log("side", &["Keep open"])?;
    let mut side =
        json!({"spawnedFrom": {"sessionId": "parent", "btw": true}, "isArchived": false});
    let path = world.record("side", "side", side.clone())?;
    side["lineageDetached"] = json!(true);
    side["cliSessionId"] = json!("side");
    let before = serde_json::to_vec(&side)?;
    let record = path.clone();
    let deleters = around(&world, move |step| {
        if step == "before archive" {
            fs::write(&record, &before).unwrap();
        }
    });
    let done = world.clean_with(DUE, deleters)?;
    assert!(
        done.archived.is_empty() && done.deleted.is_empty() && log.exists(),
        "{done:?}"
    );
    assert_eq!(serde_json::from_slice::<Value>(&fs::read(path)?)?, side);
    Ok(())
}

#[test]
fn codex_revision_holds_the_parent_of_a_spawned_thread() -> Result<()> {
    let world = World::new()?;
    world.settled_log("codex", CODEX)?;
    let parent = world.codex_log(CODEX, &["Parent"], true)?;
    let child = CODEX.replace("01a", "01b");
    let revision = CODEX.replace("01a", "01c");
    let first = world.codex_log(&child, &["Child"], true)?;
    let path = first.with_file_name(format!(
        "rollout-2026-12-01T11-00-00-{child}_{revision}.jsonl"
    ));
    fs::rename(first, &path)?;
    world.codex.execute_batch("CREATE TABLE thread_spawn_edges(parent_thread_id TEXT,child_thread_id TEXT PRIMARY KEY,status TEXT)")?;
    world.codex.execute(
        "INSERT INTO thread_spawn_edges VALUES(?1,?2,'done')",
        (CODEX, child),
    )?;
    let mut db = Writer::open(&world.db())?;
    let (_, done) = run_only(
        &world.home(),
        &mut db,
        DUE,
        None,
        &[SourceId::new(App::Codex, CODEX)],
        &combined_config(),
    )?;
    assert!(
        done.deleted.is_empty() && parent.exists() && path.exists(),
        "{done:?}"
    );
    Ok(())
}

#[test]
fn codex_revision_check_protects_a_single_file_base_outside_the_selection() -> Result<()> {
    let world = World::new()?;
    world.settled_log("codex", CODEX)?;
    let parent = world.codex_log(CODEX, &["Parent"], true)?;
    let child = CODEX.replace("01a", "01b");
    let fork = world.codex_log(&child, &["Fork"], true)?;
    let log = fs::read_to_string(&fork)?;
    let (first, rest) = log.split_once('\n').unwrap();
    let mut meta: Value = serde_json::from_str(first)?;
    meta["payload"]["history_base"] = json!({"thread_id": CODEX});
    fs::write(&fork, format!("{meta}\n{rest}"))?;
    let mut db = Writer::open(&world.db())?;
    let (_, done) = run_only(
        &world.home(),
        &mut db,
        DUE,
        None,
        &[SourceId::new(App::Codex, CODEX)],
        &combined_config(),
    )?;
    assert!(
        done.deleted.is_empty() && parent.exists() && fork.exists(),
        "{done:?}"
    );
    Ok(())
}

#[test]
fn codex_revision_check_reports_unreadable_headers() -> Result<()> {
    let world = World::new()?;
    let log = world.codex_log(CODEX, &["Unreadable"], true)?;
    world.save()?;
    let compressed = log.with_extension("jsonl.zst");
    fs::rename(log, &compressed)?;
    fs::write(compressed, "not a compressed log")?;
    let done = report(&world.home(), &Reader::open(&world.db())?, DUE, None)?;
    assert!(done.failed.iter().any(|s| s.contains(CODEX)), "{done:?}");
    Ok(())
}

#[test]
fn codex_revision_after_check_stops_the_first_t3_delete() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    world.save()?;
    let before = world.originals()?;
    let root = world
        .home()
        .join(".codex/sessions/2026/12/01")
        .join(format!("rollout-2026-12-01T10-00-00-{CODEX}.jsonl"));
    let rev = CODEX.replace("01a", "01b");
    let revision = root.with_file_name(format!("rollout-2026-12-01T11-00-00-{CODEX}_{rev}.jsonl"));
    let path = revision.clone();
    let deleters = around(&world, move |step| {
        if step == "after listing Codex files" && !path.exists() {
            fs::copy(&root, &path).unwrap();
        }
    });
    let done = world.clean_with(DUE, deleters)?;
    assert!(revision.exists());
    assert!(
        before.is_subset(&world.originals()?) && done.deleted.is_empty(),
        "{done:?}"
    );
    Ok(())
}

const FORK: &str = "01b00000-0000-7000-8000-000000000002";
const TIP: &str = "01c00000-0000-7000-8000-000000000003";

impl World {
    fn spawned(&self, parent: &str, child: &str) -> Result<()> {
        self.codex.execute_batch(
            "CREATE TABLE IF NOT EXISTS thread_spawn_edges(
                parent_thread_id TEXT, child_thread_id TEXT PRIMARY KEY, status TEXT)",
        )?;
        self.codex.execute(
            "INSERT INTO thread_spawn_edges VALUES(?1, ?2, 'closed')",
            (parent, child),
        )?;
        Ok(())
    }

    fn settled_rollout(&self, id: &str, base: Option<&str>) -> Result<PathBuf> {
        self.settled_log("codex", id)?;
        self.rollout(id, base)
    }

    fn rollout(&self, id: &str, base: Option<&str>) -> Result<PathBuf> {
        let path = self.codex_log(id, &["reply"], true)?;
        let text = fs::read_to_string(&path)?;
        let (first, second) = text.trim_end().split_once('\n').unwrap();
        let mut meta: Value = serde_json::from_str(first)?;
        let mut reply: Value = serde_json::from_str(second)?;
        let mut at = 0;
        if let Some(base) = base {
            let file: String = self.codex.query_row(
                "SELECT rollout_path FROM threads WHERE id = ?1",
                [base],
                |r| r.get(0),
            )?;
            let bytes = fs::read_to_string(file)?;
            let last: Value = serde_json::from_str(bytes.lines().last().unwrap())?;
            at = last["ordinal"].as_u64().unwrap() + 1;
            meta["payload"]["forked_from_id"] = json!(base);
            meta["payload"]["history_base"] = json!({
                "thread_id": base, "end_ordinal_exclusive": at, "end_byte_offset": bytes.len()
            });
        }
        meta["ordinal"] = json!(at);
        reply["ordinal"] = json!(at + 1);
        reply["payload"]["content"][0]["text"] = json!(id);
        fs::write(&path, format!("{meta}\n{reply}\n"))?;
        Ok(path)
    }
}

#[test]
fn codex_state_links_spawned_chats_without_reading_message_bodies() -> Result<()> {
    let w = World::new()?;
    w.settled_log("codex", CODEX)?;
    let parent = w.codex_log(CODEX, &["Parent"], true)?;
    w.save()?;
    let child = w.codex_log(FORK, &["Child"], true)?;
    let grandchild = w.codex_log(TIP, &["Grandchild"], true)?;
    w.spawned(CODEX, FORK)?;
    w.spawned(FORK, TIP)?;
    append(&grandchild, "incomplete provider message")?;
    let preview = report(&w.home(), &Reader::open(&w.db())?, DUE, None)?;
    assert!(preview.deleted.is_empty(), "{preview:?}");
    let done = w.clean(DUE)?;
    assert!(done.failed.is_empty(), "{done:?}");
    assert!(
        !parent.exists() && !child.exists() && !grandchild.exists(),
        "{done:?}"
    );
    Ok(())
}

#[test]
fn a_self_contained_codex_fork_does_not_need_its_standalone_parent() -> Result<()> {
    let w = World::new()?;
    let parent = w.rollout(CODEX, None)?;
    let fork = w.settled_rollout(FORK, None)?;
    let log = fs::read_to_string(&fork)?;
    let (first, body) = log.split_once('\n').unwrap();
    let mut meta: Value = serde_json::from_str(first)?;
    meta["payload"]["forked_from_id"] = json!(CODEX);
    fs::write(&fork, format!("{meta}\n{body}"))?;
    let done = w.clean(DUE)?;
    assert!(parent.exists() && !fork.exists(), "{done:?}");
    Ok(())
}

#[test]
fn nested_codex_forks_go_first_and_a_second_run_has_nothing_to_do() -> Result<()> {
    let w = World::new()?;
    w.settled_rollout(CODEX, None)?;
    w.settled_rollout(FORK, Some(CODEX))?;
    w.settled_rollout(TIP, Some(FORK))?;
    w.save()?;
    let before = w.saved()?;
    let db = Reader::open(&w.db())?;
    let preview = report(&w.home(), &db, DUE, None)?;
    assert_eq!(preview.deleted.len(), 3, "{preview:?}");
    let order = Rc::new(RefCell::new(vec![]));
    let seen = order.clone();
    let deleters = around(&w, move |step| {
        if let Some(id) = step.strip_prefix("before codex:") {
            seen.borrow_mut().push(id.to_owned());
        }
    });
    let done = w.clean_with(DUE, deleters)?;
    assert_eq!(done.deleted.len(), 3, "{done:?}");
    assert_eq!(*order.borrow(), [TIP, FORK, CODEX]);
    assert!(w.clean(DUE)?.deleted.is_empty());
    let after = w.saved()?;
    for id in [CODEX, FORK, TIP] {
        let key = format!("codex:{id} t3:{id}");
        assert!(after[&key].0);
        assert!(!before[&key].1.is_empty());
        assert_eq!(before[&key].1, after[&key].1);
    }
    Ok(())
}

#[test]
fn codex_forks_obey_selection_limit_and_the_last_siblings_wait() -> Result<()> {
    let w = World::new()?;
    let base = w.settled_rollout(CODEX, None)?;
    let fork = w.settled_rollout(FORK, Some(CODEX))?;
    let sibling = w.settled_rollout(TIP, Some(CODEX))?;
    w.save()?;
    for (limit, only) in [
        (Some(2), vec![]),
        (None, vec![SourceId::new(App::Codex, CODEX)]),
        (None, vec![SourceId::new(App::Codex, FORK)]),
    ] {
        let mut db = Writer::open(&w.db())?;
        let preview = report_only(&w.home(), &db, DUE, limit, &only, &combined_config())?;
        assert!(preview.deleted.is_empty(), "{preview:?}");
        let (_, done) = run_only(&w.home(), &mut db, DUE, limit, &only, &combined_config())?;
        assert!(done.deleted.is_empty(), "{done:?}");
    }
    w.codex
        .execute("UPDATE threads SET is_pinned=1 WHERE id=?1", [TIP])?;
    assert!(w.clean(DUE)?.deleted.is_empty());
    w.codex
        .execute("UPDATE threads SET is_pinned=0 WHERE id=?1", [TIP])?;
    w.set(TIP, json!({"settledAt":"2026-12-01T11:00:01Z"}))?;
    assert!(w.clean(DUE)?.deleted.is_empty());
    assert!(base.exists() && fork.exists() && sibling.exists());
    let done = w.clean(DUE + 1000)?;
    assert_eq!(done.deleted.len(), 3, "{done:?}");
    Ok(())
}

#[test]
fn a_broken_message_in_a_codex_base_does_not_hold_settled_threads() -> Result<()> {
    let w = World::new()?;
    let base = w.settled_rollout(CODEX, None)?;
    let fork = w.settled_rollout(FORK, Some(CODEX))?;
    let other = w.settled_rollout(TIP, None)?;
    w.save()?;
    writeln!(fs::OpenOptions::new().append(true).open(&base)?, "broken")?;
    let done = w.clean(DUE)?;
    assert!(
        !base.exists() && !fork.exists() && !other.exists(),
        "{done:?}"
    );
    Ok(())
}

#[test]
fn a_codex_fork_can_outlive_its_verified_base() -> Result<()> {
    let (w, fork) = archived_codex_base()?;
    let before = w.saved()?;
    let preview = report(&w.home(), &Reader::open(&w.db())?, DUE, None)?;
    assert_eq!(preview.deleted.len(), 1, "{preview:?}");
    assert!(w.clean(DUE - 1)?.deleted.is_empty());
    let later = fork.clone();
    let deleters = around(&w, move |step| {
        if step == format!("after t3:{FORK}") {
            let message = json!({"type":"response_item","ordinal":4,"timestamp":date(5),
                "payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"late reply"}]}});
            writeln!(
                fs::OpenOptions::new().append(true).open(&later).unwrap(),
                "{message}"
            )
            .unwrap();
        }
    });
    let stopped = w.clean_with(DUE, deleters)?;
    assert!(stopped.deleted.is_empty() && fork.exists(), "{stopped:?}");
    let done = w.clean(DUE)?;
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    assert!(!fork.exists());
    let after = w.saved()?;
    let parent = format!("codex:{CODEX}");
    assert_eq!(after[&parent], before[&parent]);
    let child = format!("codex:{FORK} t3:{FORK}");
    assert_eq!(after[&child].1, before[&child].1);
    Ok(())
}

fn archived_codex_base() -> Result<(World, PathBuf)> {
    let w = World::new()?;
    let base = w.rollout(CODEX, None)?;
    w.save()?;
    let fork = w.settled_rollout(FORK, Some(CODEX))?;
    codex_copy_tests::set_reply_id(&fork, "m1")?;
    fs::remove_file(&base)?;
    w.codex
        .execute("DELETE FROM threads WHERE id=?1", [CODEX])?;
    let id = SourceId::new(App::Codex, CODEX);
    {
        let mut db = Writer::open(&w.db())?;
        db.mark_checked(&id, FINISHED)?;
        db.mark_gone(&id, FINISHED)?;
    }
    w.save()?;
    Ok((w, fork))
}

#[test]
fn archived_codex_base_requires_t3_ownership_but_no_message_boundary() -> Result<()> {
    let (w, fork) = archived_codex_base()?;
    let preview = || report(&w.home(), &Reader::open(&w.db())?, DUE, None);
    let text = fs::read_to_string(&fork)?;
    let (header, rest) = text.split_once('\n').unwrap();
    let mut meta: Value = serde_json::from_str(header)?;
    meta["payload"]["history_base"]["end_byte_offset"] = json!(1);
    fs::write(&fork, format!("{meta}\n{rest}"))?;
    assert_eq!(preview()?.deleted.len(), 1);
    fs::write(&fork, text)?;
    assert_eq!(preview()?.deleted.len(), 1);
    w.t3.execute(
        "DELETE FROM orchestration_v2_projection_provider_threads WHERE thread_id=?1",
        [FORK],
    )?;
    assert!(preview()?.deleted.is_empty());
    assert!(fork.exists());
    Ok(())
}

#[test]
fn archived_codex_base_cannot_replace_a_header_spawn_parent() -> Result<()> {
    for parent in [
        json!({"parent_thread_id":CODEX}),
        json!({"source":{"subagent":{"thread_spawn":{"parent_thread_id":CODEX}}}}),
    ] {
        let (w, fork) = archived_codex_base()?;
        let text = fs::read_to_string(&fork)?;
        let (header, rest) = text.split_once('\n').unwrap();
        let mut meta: Value = serde_json::from_str(header)?;
        meta["payload"] = with(meta["payload"].clone(), parent);
        fs::write(&fork, format!("{meta}\n{rest}"))?;
        let held = w.clean(DUE)?;
        assert!(held.deleted.is_empty() && fork.exists(), "{held:?}");
    }
    Ok(())
}

#[test]
fn archived_codex_base_requires_a_fresh_owner_before_t3_deletion() -> Result<()> {
    let (w, fork) = archived_codex_base()?;
    let t3 = Connection::open(w.t3.path().unwrap())?;
    let deleters = around(&w, move |step| {
        if step == "after listing Codex files" {
            t3.execute(
                "DELETE FROM orchestration_v2_projection_provider_threads WHERE thread_id=?1",
                [FORK],
            )
            .unwrap();
        }
    });
    let done = w.clean_with(DUE, deleters)?;
    assert!(done.deleted.is_empty() && fork.exists(), "{done:?}");
    assert!(w.originals()?.contains(&format!("t3:{FORK}")));
    Ok(())
}

#[test]
fn archived_codex_base_that_returns_during_cleanup_holds_the_fork() -> Result<()> {
    let (w, fork) = archived_codex_base()?;
    let base = fork.with_file_name(format!("rollout-date-{CODEX}.jsonl"));
    let calls = Cell::new(0);
    let deleters = around(&w, move |step| {
        if step == "after listing Codex files" {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                fs::write(&base, "{}\n").unwrap();
            }
        }
    });
    let done = w.clean_with(DUE, deleters)?;
    assert!(done.deleted.is_empty() && fork.exists(), "{done:?}");
    assert!(w.originals()?.contains(&format!("t3:{FORK}")));
    Ok(())
}

#[test]
fn archived_codex_base_allows_a_duplicate_fork_file() -> Result<()> {
    let (w, fork) = archived_codex_base()?;
    let copy = w
        .home()
        .join(".codex/sessions/2026/12/01")
        .join(fork.file_name().unwrap());
    fs::copy(&fork, &copy)?;
    let done = w.clean(DUE)?;
    assert!(!fork.exists() && !copy.exists(), "{done:?}");
    Ok(())
}

#[test]
fn archived_codex_base_cannot_replace_a_spawn_parent() -> Result<()> {
    let (w, fork) = archived_codex_base()?;
    w.spawned(CODEX, FORK)?;
    let held = w.clean(DUE)?;
    assert!(held.deleted.is_empty() && fork.exists(), "{held:?}");
    Ok(())
}

#[test]
fn an_interrupted_codex_fork_delete_leaves_the_base_for_the_next_run() -> Result<()> {
    let w = World::new()?;
    let base = w.settled_rollout(CODEX, None)?;
    let fork = w.settled_rollout(FORK, Some(CODEX))?;
    w.save()?;
    let deleters = around(&w, move |step| {
        if step == format!("after codex:{FORK}") {
            panic!("stopped after native delete");
        }
    });
    assert!(catch_unwind(AssertUnwindSafe(|| w.clean_with(DUE, deleters))).is_err());
    assert!(base.exists() && !fork.exists());
    let done = w.clean(DUE)?;
    assert!(!base.exists() && done.failed.is_empty(), "{done:?}");
    Ok(())
}

#[test]
fn a_t3_family_with_its_own_fork_waits_for_settlement() -> Result<()> {
    let w = World::new()?;
    w.thread("root", None, json!({"settledOverride": null}))?;
    w.thread("side", Some("root"), json!({}))?;
    w.ran("root", "codex", CODEX)?;
    w.ran("side", "codex", FORK)?;
    let base = w.rollout(CODEX, None)?;
    let fork = w.rollout(FORK, Some(CODEX))?;
    assert!(w.clean(DUE)?.deleted.is_empty());
    w.set("root", json!({"settledOverride": "settled"}))?;
    let seen = base.clone();
    let deleters = around(&w, move |step| {
        if step == format!("before codex:{FORK}") {
            assert!(seen.exists());
        }
    });
    let done = w.clean_with(DUE, deleters)?;
    assert!(!base.exists() && !fork.exists(), "{done:?}");
    assert_eq!(done.deleted.len(), 1);
    assert_eq!(done.deleted[0].chats, 2);
    Ok(())
}

#[test]
fn shared_history_includes_native_spawn_edges_missing_from_the_archive() -> Result<()> {
    let w = World::new()?;
    let parent = w.settled_rollout(CODEX, None)?;
    let fork = w.settled_rollout(FORK, Some(CODEX))?;
    let spawned = w.settled_rollout(TIP, None)?;
    w.spawned(CODEX, TIP)?;
    w.codex
        .execute("UPDATE threads SET is_pinned=1 WHERE id=?1", [TIP])?;
    let done = w.clean(DUE)?;
    assert!(
        parent.exists() && fork.exists() && spawned.exists(),
        "{done:?}"
    );
    w.codex
        .execute("UPDATE threads SET is_pinned=0 WHERE id=?1", [TIP])?;
    let deleters = around(&w, move |step| {
        if step == format!("before codex:{CODEX}") {
            assert!(!fork.exists() && !spawned.exists());
        }
    });
    let done = w.clean_with(DUE, deleters)?;
    assert_eq!(done.deleted.len(), 3, "{done:?}");
    Ok(())
}

#[test]
fn a_spawn_cycle_keeps_the_whole_group_even_with_a_ready_fork() -> Result<()> {
    let w = World::new()?;
    let base = w.settled_rollout(CODEX, None)?;
    let fork = w.settled_rollout(FORK, Some(CODEX))?;
    let tip = w.settled_rollout(TIP, Some(FORK))?;
    w.spawned(FORK, CODEX)?;
    w.save()?;
    let preview = report(&w.home(), &Reader::open(&w.db())?, DUE, None)?;
    assert_eq!(preview.kept.get(&Keep::CodexHistory), Some(&3));
    let done = w.clean(DUE)?;
    assert_eq!(done.kept.get(&Keep::CodexHistory), Some(&3));
    assert!(base.exists() && fork.exists() && tip.exists());
    Ok(())
}

#[test]
fn a_fork_must_go_before_both_its_base_and_its_spawn_parent() -> Result<()> {
    let w = World::new()?;
    let base = w.settled_rollout(CODEX, None)?;
    let parent = w.settled_rollout(FORK, Some(CODEX))?;
    let tip = w.settled_rollout(TIP, Some(CODEX))?;
    w.spawned(FORK, TIP)?;
    let deleters = around(&w, move |step| {
        if step == format!("before codex:{TIP}") {
            assert!(parent.exists() && base.exists());
        }
        if step == format!("before codex:{FORK}") {
            assert!(!tip.exists() && base.exists());
        }
    });
    let done = w.clean_with(DUE, deleters)?;
    assert_eq!(done.deleted.len(), 3, "{done:?}");
    Ok(())
}

#[test]
fn a_new_fork_after_the_first_delete_stops_the_base() -> Result<()> {
    let w = World::new()?;
    let base = w.settled_rollout(CODEX, None)?;
    let fork = w.settled_rollout(FORK, Some(CODEX))?;
    let new = w.rollout(TIP, Some(CODEX))?;
    let pending = w.dir.path().join("pending");
    fs::rename(&new, &pending)?;
    let deleters = around(&w, move |step| {
        if step == format!("after codex:{FORK}") {
            fs::rename(&pending, &new).unwrap();
        }
    });
    let done = w.clean_with(DUE, deleters)?;
    assert!(base.exists() && !fork.exists(), "{done:?}");
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    Ok(())
}

#[test]
fn linked_chats_archive_and_delete_together_while_listed() -> Result<()> {
    let w = World::new()?;
    w.rollout(CODEX, None)?;
    w.rollout(FORK, Some(CODEX))?;
    w.codex.execute(
        "UPDATE threads SET archived=0, archived_at=NULL WHERE id IN (?1,?2)",
        (CODEX, FORK),
    )?;
    for (thread, id) in [("root", CODEX), ("fork", FORK)] {
        w.thread(thread, None, json!({}))?;
        w.ran(thread, "codex", id)?;
    }
    app_list(&w, &[FORK])?;
    w.save()?;
    let early = w.clean(DUE - 1)?;
    assert!(early.archived.is_empty() && early.deleted.is_empty());
    let mut db = Writer::open(&w.db())?;
    let preview = report(&w.home(), &db, DUE, Some(1))?;
    assert!(preview.archived.is_empty() && preview.deleted.is_empty());
    let (_, limited) = run(&w.home(), &mut db, DUE, Some(1))?;
    assert!(limited.archived.is_empty() && limited.deleted.is_empty());
    let preview = report(&w.home(), &db, DUE, None)?;
    assert_eq!(preview.archived.get(&App::Codex), Some(&2), "{preview:?}");
    drop(db);
    let done = w.clean(DUE)?;
    assert_eq!(done.archived, preview.archived);
    assert_eq!(done.deleted.len(), 2, "{done:?}");
    Ok(())
}

#[test]
fn redacted_copy_passes_the_final_check() -> Result<()> {
    let world = World::new()?;
    world.settled_log("codex", CODEX)?;
    let key = format!("ghp_{}", "aB3dE6".repeat(6));
    world.say_in_t3(CODEX, 2, &key)?;
    let log = world.codex_log(CODEX, &[&key], true)?;
    world.save()?;
    assert!(world.saved()?[&format!("codex:{CODEX} t3:{CODEX}")]
        .1
        .iter()
        .any(|e| e.text == "[redacted]"));
    world.clean(DUE + DAY)?;
    assert!(!log.exists());
    Ok(())
}

#[test]
fn excluding_a_source_or_project_protects_the_whole_family_before_and_after_saving() -> Result<()> {
    for filter in [
        "claude = false",
        "codex = false",
        "opencode = false",
        "t3 = false",
        "exclude_projects = ['Private']",
    ] {
        let world = World::new()?;
        world.add_family()?;
        world
            .t3
            .execute("INSERT INTO projection_projects VALUES('p', 'Private')", [])?;
        let originals = world.originals()?;
        let mut config: Config = toml::from_str(&format!("[sources]\n{filter}"))?;
        let mut db = Writer::open(&world.db())?;
        let (_, done) = run_only(&world.home(), &mut db, DUE, None, &[], &config)?;
        assert!(
            done.archived.is_empty()
                && done.deleted.is_empty()
                && db.chats()?.len() == 3
                && db
                    .sources()?
                    .iter()
                    .all(|s| !FAMILY.contains(&s.id.to_string().as_str())),
            "{filter}: {done:?}"
        );
        drop(db);
        world.save()?;
        let mut db = Writer::open(&world.db())?;
        let only = [SourceId::new(App::T3, "main")];
        let report = report_only(&world.home(), &db, DUE, None, &only, &config)?;
        assert_eq!(report.kept[&Keep::Excluded], 5);
        config.delete = DeleteMode::ProvidersAndT3;
        let report = report_only(&world.home(), &db, DUE, None, &[], &config)?;
        assert_eq!(report.kept[&Keep::Excluded], 6);
        let (_, done) = run_only(&world.home(), &mut db, DUE, None, &[], &config)?;
        assert!(
            done.archived.is_empty() && done.deleted.is_empty(),
            "{done:?}"
        );
        assert_eq!(world.originals()?, originals);
        assert!(db.sources()?.iter().all(|s| s.gone_at.is_none()));
    }
    Ok(())
}

#[test]
fn maintenance_can_leave_finished_chats_unarchived() -> Result<()> {
    let world = World::new()?;
    world.add_family()?;
    let mut config = combined_config();
    config.maintenance.archive_finished_chats = false;
    let mut db = Writer::open(&world.db())?;
    app_list(&world, &[CODEX])?;
    save::run(&mut db, &extract::open(&world.home())?, FINISHED)?;
    assert!(report_only(&world.home(), &db, DUE, None, &[], &config)?
        .archived
        .is_empty());
    assert!(!report(&world.home(), &db, DUE, None)?.archived.is_empty());
    let (_, done) = run_only(&world.home(), &mut db, DUE, None, &[], &config)?;
    assert!(done.archived.is_empty());
    assert_eq!(done.deleted.len(), 1, "{done:?}");
    Ok(())
}

#[test]
fn the_saved_copy_becomes_searchable_after_an_excluded_thread_disappears() -> Result<()> {
    let w = World::new()?;
    w.thread("removed", None, json!({}))?;
    w.save()?;
    w.t3.execute(
        "DELETE FROM orchestration_v2_projection_threads WHERE thread_id='removed'",
        [],
    )?;
    let config: Config = toml::from_str("[sources]\nt3 = false")?;
    let mut db = Writer::open(&w.db())?;
    let id = SourceId::new(App::T3, "removed");
    assert_eq!(db.searchable_chat_id(&id)?, None);
    let (_, done) = run_only(&w.home(), &mut db, DUE, None, &[], &config)?;
    assert!(done.deleted.is_empty());
    assert!(db.searchable_chat_id(&id)?.is_some());
    Ok(())
}

#[test]
fn an_excluded_codex_child_protects_its_parent_even_when_only_codex_knows_the_link() -> Result<()> {
    let w = World::new()?;
    w.thread("parent", None, json!({}))?;
    w.ran("parent", "codex", CODEX)?;
    let parent = w.codex_log(CODEX, &["parent"], false)?;
    let child = w.codex_log(TIP, &["child"], false)?;
    w.spawned(CODEX, TIP)?;
    let log = fs::read_to_string(&child)?;
    let cwd = w.home().join("private/subfolder");
    fs::write(
        &child,
        log.replacen(
            "\"payload\":{",
            &format!("\"payload\":{{\"cwd\":{},", json!(cwd)),
            1,
        ),
    )?;
    let config: Config = toml::from_str("[sources]\nexclude_projects = ['~/private/', 'Unknown']")?;
    let mut db = Writer::open(&w.db())?;
    let (saved, done) = run_only(&w.home(), &mut db, DUE, None, &[], &config)?;
    assert!(saved.failed.is_empty(), "{saved:?}");
    assert!(saved.notes.iter().any(|n| n.contains("Unknown")));
    assert!(db.source(&SourceId::new(App::Codex, CODEX))?.is_none());
    assert!(done.archived.is_empty() && parent.exists() && child.exists());
    drop(db);
    w.save()?;
    let mut db = Writer::open(&w.db())?;
    let only = [SourceId::new(App::T3, "parent")];
    let (_, done) = run_only(&w.home(), &mut db, DUE, None, &only, &config)?;
    assert!(
        done.archived.is_empty() && done.deleted.is_empty() && parent.exists() && child.exists()
    );
    Ok(())
}

#[test]
fn deleting_an_opencode_session_takes_the_ones_it_started() -> Result<()> {
    let w = World::new()?;
    w.session("a", None, &["Root"])?;
    w.session("b", Some("a"), &["Child"])?;
    let there = list_readable(&extract::open(&w.home())?);
    let deleters = delete::open(&w.home());
    let deleter = deleters.iter().find(|d| d.store() == App::OpenCode);
    let deleter = deleter.unwrap();
    assert_eq!(deleter.deleted_together_with("a", &there)?.len(), 2);
    deleter.delete("a")?;
    assert_eq!(w.originals()?.len() + 2, there.len());
    Ok(())
}

#[test]
fn a_session_in_opencodes_earlier_table_is_neither_saved_nor_deleted() -> Result<()> {
    let w = World::new()?;
    w.add_family()?;
    w.opencode.execute(
        "INSERT INTO session(id, parent_id) VALUES ('ses_old', 'ses_2')",
        [],
    )?;
    w.save()?;
    assert!(!w.saved()?.keys().any(|name| name.contains("ses_old")));
    let done = w.clean(DUE)?;
    assert!(!w.originals()?.contains("opencode:ses_2"), "{done:?}");
    let left: String = (w.opencode).query_row("SELECT id FROM session", [], |r| r.get(0))?;
    assert_eq!(left, "ses_old");
    Ok(())
}

#[path = "codex_copy_tests.rs"]
mod codex_copy_tests;

#[path = "side_tests.rs"]
mod side_tests;

#[path = "linked_tests.rs"]
mod linked_tests;

#[path = "claude_replay_tests.rs"]
mod claude_replay_tests;

#[test]
fn git_changes_after_saving_wait_for_the_next_sync() -> Result<()> {
    let world = World::new()?;
    world.thread("maps", None, json!({"branch":"main"}))?;
    world.save()?;
    for change in [
        json!({"branch":"fix/maps"}),
        json!({"pullRequests":[{"url":"https://github.com/guide_team/maps/pull/12","snapshot":{"state":"merged"}}]}),
    ] {
        world.set("maps", change)?;
        let preview = report(&world.home(), &Reader::open(&world.db())?, DUE, None)?;
        assert_eq!(preview.kept.get(&Keep::Differs), Some(&1), "{preview:?}");
        world.save()?;
        let preview = report(&world.home(), &Reader::open(&world.db())?, DUE, None)?;
        assert_eq!(preview.deleted.len(), 1, "{preview:?}");
    }
    Ok(())
}

#[test]
fn a_reply_missing_from_t3_never_enters_the_archive() -> Result<()> {
    let world = World::new()?;
    world.thread("garden", None, json!({}))?;
    world.ran("garden", "claudeAgent", CLAUDE)?;
    let original = world.claude_log(CLAUDE, &["Asked in garden"])?;
    let row = json!({"type":"assistant","timestamp":date(4),"cwd":"/work/orchid",
        "message":{"role":"assistant","model":"orchid-model","content":"A white orchid"}});
    append(&original, &format!("{row}\n"))?;
    let title = json!({"type":"custom-title","customTitle":"orchid title"});
    append(&original, &format!("{title}\n"))?;
    world.save()?;
    let check = || -> Result<()> {
        let db = Reader::open(&world.db())?;
        let source = db.source(&SourceId::new(App::Claude, CLAUDE))?.unwrap();
        let chat = db.chat(source.chat)?.unwrap();
        assert_eq!(chat.details.title.as_deref(), Some("garden"));
        assert_eq!(chat.details.project, None);
        assert_eq!(chat.details.model.as_deref(), Some("gpt"));
        assert_eq!(chat.details.tokens, store::Tokens::default());
        assert!(!source.read_up_to.contains("orchid"));
        for (word, count) in [("garden", 1), ("orchid", 0)] {
            let filter = Filter {
                kinds: vec![store::EntryKind::Message],
                pattern: Some(store::Pattern::literal(&[word], true)?),
                ..Filter::default()
            };
            assert_eq!(db.exact(&filter)?.unwrap().chats().len(), count);
        }
        let saved = world.saved()?;
        let entries = &saved[&format!("claude:{CLAUDE} t3:garden")].1;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].text, "Asked in garden");
        assert!(entries[0].same_as.is_empty());
        Ok(())
    };
    check()?;
    assert_eq!(world.clean(DUE)?.deleted.len(), 1);
    assert!(!original.exists());
    check()
}

#[test]
fn same_length_opencode_edits_after_t3_deletion_hold_until_restored() -> Result<()> {
    let world = World::new()?;
    world.thread("fruit", None, json!({}))?;
    world.ran("fruit", "opencode", "ses_fruit")?;
    world.session("ses_fruit", None, &["pear"])?;
    let db = Connection::open(world.opencode.path().unwrap())?;
    let deleters = around(&world, move |step| {
        if step == "after t3:fruit" {
            db.execute("UPDATE session_message SET data=replace(data,'pear','plum') WHERE session_id='ses_fruit'", []).unwrap();
        }
    });
    let done = world.clean_with(DUE, deleters)?;
    assert!(done.kept.contains_key(&Keep::News), "{done:?}");
    let id = SourceId::new(App::OpenCode, "ses_fruit");
    let before = Reader::open(&world.db())?.source(&id)?.unwrap();
    for now in [DUE + DAY, DUE + 10 * DAY] {
        world.retry_changed(now)?;
        assert_eq!(Reader::open(&world.db())?.source(&id)?.unwrap(), before);
        assert!(world.originals()?.contains("opencode:ses_fruit"));
    }
    world.opencode.execute(
        "UPDATE session_message SET data=replace(data,'plum','pear') WHERE session_id='ses_fruit'",
        [],
    )?;
    assert_eq!(world.clean(DUE + 11 * DAY)?.deleted.len(), 1);
    assert!(!world.originals()?.contains("opencode:ses_fruit"));
    Ok(())
}
