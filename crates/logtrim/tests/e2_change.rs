use anyhow::Result;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
    sync::RwLock,
    time::{Duration, SystemTime},
};
use store::{Filter, Reader, SourceId, Writer};

static SPAWN: RwLock<()> = RwLock::new(());

const CLAUDE: &str = "c1000000-0000-4000-8000-000000000001";
const CODEX: &str = "01a00000-0000-7000-8000-000000000001";
const SETTLED: &str = "2026-12-01T11:00:00Z";
const JUST_BEFORE: &str = "2026-12-31T10:59:59.999Z";
const DUE: &str = "2026-12-31T11:00:00Z";

struct World {
    dir: tempfile::TempDir,
    t3: Connection,
    codex: Connection,
    zone: Option<&'static str>,
}

impl World {
    fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let home = dir.path().join("home");
        fs::create_dir_all(home.join(".t3/userdata"))?;
        fs::create_dir_all(home.join(".codex/sessions/2026/12/01"))?;
        fs::create_dir_all(home.join(".claude/projects/-code"))?;
        fs::write(home.join(".logtrim-test"), "")?;
        let t3 = Connection::open(home.join(".t3/userdata/statev2.sqlite"))?;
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
             CREATE TABLE orchestration_v2_projection_context_transfers (
                source_thread_id TEXT, target_thread_id TEXT, type TEXT);
             CREATE TABLE scheduled_tasks (thread_id TEXT, enabled INTEGER, thread_mode TEXT);",
        )?;
        let codex = Connection::open(home.join(".codex/state_5.sqlite"))?;
        codex.execute_batch(
            "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, name TEXT,
                archived INTEGER, archived_at INTEGER, is_pinned INTEGER DEFAULT 0)",
        )?;
        let world = Self {
            dir,
            t3,
            codex,
            zone: None,
        };
        world.thread("stays")?;
        world.claude("stays", &[claude_line(1, "user", "Claude stays")])?;
        world.codex_log(&CODEX.replace("01a", "01f"), &["Codex stays"])?;
        Ok(world)
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }
    fn db(&self) -> PathBuf {
        self.dir.path().join("chats.db")
    }

    fn thread(&self, id: &str) -> Result<()> {
        self.t3.execute(
            "INSERT INTO orchestration_v2_projection_threads
             VALUES (?1, 'p', ?1, NULL, NULL, '{\"lineage\":{}}', 'codex')",
            [id],
        )?;
        self.say(id, 1, "user", &format!("Asked in {id}"))
    }
    fn set(&self, thread: &str, more: Value) -> Result<()> {
        self.t3.execute(
            "UPDATE orchestration_v2_projection_threads
             SET payload_json = json_patch(payload_json, ?2) WHERE thread_id = ?1",
            (thread, more.to_string()),
        )?;
        Ok(())
    }
    fn settle(&self, thread: &str, at: &str) -> Result<()> {
        self.set(
            thread,
            json!({ "settledOverride": "settled", "settledAt": at, "unsettledAt": null }),
        )
    }
    /// T3 Code settled it by itself on `on`, and dates that to `at`, when it was last used.
    fn settle_by_itself(&self, thread: &str, at: &str, on: &str) -> Result<()> {
        self.settle(thread, at)?;
        self.command(thread, "thread.auto-settle", on, "accepted")
    }
    fn command(&self, thread: &str, name: &str, at: &str, status: &str) -> Result<()> {
        self.t3.execute(
            "INSERT INTO orchestration_command_receipts
             VALUES (?1 || ?2 || ?3, 'thread', ?1, ?2, ?3, ?4)",
            [thread, name, at, status],
        )?;
        Ok(())
    }
    fn reopen(&self, thread: &str, at: &str) -> Result<()> {
        self.set(
            thread,
            json!({ "settledOverride": null, "settledAt": null, "unsettledAt": at }),
        )
    }
    fn say(&self, thread: &str, second: u32, role: &str, text: &str) -> Result<()> {
        self.t3.execute(
            "INSERT INTO orchestration_v2_projection_messages
             VALUES (?1 || ' ' || ?2, ?1, ?3, ?4, ?4, ?5, NULL)",
            (
                thread,
                second,
                role,
                date(second),
                json!({ "text": text, "createdBy": "user" }).to_string(),
            ),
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
    fn delete_thread(&self, id: &str) -> Result<()> {
        self.t3.execute(
            "UPDATE orchestration_v2_projection_threads SET deleted_at = ?2 WHERE thread_id = ?1",
            [id, SETTLED],
        )?;
        Ok(())
    }

    fn claude_path(&self, id: &str) -> PathBuf {
        self.home()
            .join(format!(".claude/projects/-code/{id}.jsonl"))
    }
    fn claude(&self, id: &str, lines: &[String]) -> Result<PathBuf> {
        let path = self.claude_path(id);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, lines.concat())?;
        Ok(path)
    }
    fn codex_log(&self, id: &str, texts: &[&str]) -> Result<PathBuf> {
        let name = format!(".codex/sessions/2026/12/01/rollout-2026-12-01T10-00-00-{id}.jsonl");
        let path = self.home().join(name);
        let meta = json!({ "type": "session_meta", "timestamp": date(0), "payload": { "id": id } });
        let mut log = format!("{meta}\n");
        for (n, text) in texts.iter().enumerate() {
            let message = json!({ "type": "message", "role": "assistant",
                                  "content": [{ "type": "output_text", "text": text }] });
            let time = date(n as u32 + 2);
            let line = json!({ "type": "response_item", "timestamp": time, "payload": message });
            log += &format!("{line}\n");
        }
        fs::write(&path, log)?;
        self.codex.execute(
            "INSERT OR REPLACE INTO threads VALUES (?1, ?2, NULL, 0, NULL, 0)",
            (id, path.to_str()),
        )?;
        Ok(path)
    }

    fn settled_claude(&self) -> Result<PathBuf> {
        self.thread("main")?;
        self.ran("main", "claudeAgent", CLAUDE)?;
        self.settle("main", SETTLED)?;
        let log = self.claude(CLAUDE, &[claude_line(1, "user", "Asked in main")])?;
        self.save();
        Ok(log)
    }

    fn family(&self) -> Result<()> {
        self.thread("main")?;
        self.ran("main", "claudeAgent", CLAUDE)?;
        self.ran("main", "codex", CODEX)?;
        self.claude(CLAUDE, &[claude_line(1, "user", "Asked in main")])?;
        self.codex_log(CODEX, &["Said in Codex"])?;
        Ok(())
    }
    fn is_there(&self) -> bool {
        let name = format!("rollout-2026-12-01T10-00-00-{CODEX}.jsonl");
        let codex = self.home().join(".codex");
        let sql = "SELECT count(*) FROM orchestration_v2_projection_threads
                   WHERE thread_id = 'main'";
        let there = [
            self.claude_path(CLAUDE).exists(),
            codex.join("sessions/2026/12/01").join(&name).exists()
                || codex.join("archived_sessions").join(&name).exists(),
            self.t3.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap() == 1,
        ];
        assert!(there.iter().all(|t| *t == there[0]), "{there:?}");
        there[0]
    }

    fn logtrim(&self, args: &[&str]) -> (bool, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_logtrim"));
        command
            .env("HOME", self.home())
            .env_remove("XDG_CONFIG_HOME");
        command.arg(args[0]).arg("--home").arg(self.home());
        command.arg("--db").arg(self.db()).args(&args[1..]);
        if let Some(zone) = self.zone {
            command.env("TZ", zone);
        }
        let child = {
            let _guard = SPAWN.read().unwrap();
            command
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        };
        let out = child.wait_with_output().unwrap();
        let text = [out.stdout, out.stderr].concat();
        (out.status.success(), String::from_utf8(text).unwrap())
    }
    fn save(&self) -> String {
        let (ok, text) = self.logtrim(&["sync"]);
        assert!(ok, "{text}");
        text
    }
    fn clean(&self, now: &str) -> String {
        let (ok, text) = self.logtrim(&["sync", "--delete", "providers-and-t3", "--now", now]);
        assert!(ok, "{text}");
        text
    }

    fn texts(&self, id: &str) -> Result<Vec<String>> {
        let db = Reader::open(&self.db())?;
        let source = db.source(&id.parse::<SourceId>()?)?.expect("saved");
        let mut texts = vec![];
        db.scan(source.chat, &Filter::default(), |e| {
            texts.push(e.text);
            Ok(true)
        })?;
        Ok(texts)
    }
    fn is_deleted(&self, id: &str) -> Result<bool> {
        let db = Reader::open(&self.db())?;
        let source = db.source(&id.parse::<SourceId>()?)?.expect("saved");
        Ok(db.chat(source.chat)?.unwrap().deleted_at.is_some())
    }
}

fn date(second: u32) -> String {
    format!("2026-12-01T10:{:02}:{:02}Z", second / 60, second % 60)
}

fn claude_line(second: u32, who: &str, text: &str) -> String {
    let content = json!([{ "type": "text", "text": text }]);
    let line = json!({ "type": who, "timestamp": date(second), "message": { "content": content } });
    format!("{line}\n")
}

fn subagent(world: &World, session: &str, lines: &[String]) -> Result<PathBuf> {
    let folder = world.claude_path(session).with_extension("");
    fs::create_dir_all(folder.join("subagents"))?;
    let path = folder.join("subagents/agent-a1.jsonl");
    fs::write(&path, lines.concat())?;
    Ok(path)
}

fn has(texts: &[String], text: &str) -> bool {
    texts.iter().any(|t| t.contains(text))
}

#[test]
fn provider_cleanup_does_not_explain_an_empty_t3_database() -> Result<()> {
    let world = World::new()?;
    world.delete_thread("stays")?;
    let log = world.settled_claude()?;
    let (ok, text) = world.logtrim(&["sync", "--delete", "providers", "--now", DUE]);
    assert!(ok && !log.exists(), "{text}");

    world.delete_thread("main")?;
    let (ok, text) = world.logtrim(&["sync"]);
    assert!(!ok && text.contains("none of the 1 originals"), "{text}");
    assert!(!world.is_deleted("t3:main")?);

    world.t3.execute(
        "UPDATE orchestration_v2_projection_threads SET deleted_at = NULL WHERE thread_id = 'main'",
        [],
    )?;
    world.say("main", 2, "assistant", "Continued in T3")?;
    world.save();
    assert!(has(&world.texts("t3:main")?, "Continued in T3"));
    Ok(())
}

#[test]
fn a_retained_thread_can_continue_and_later_be_deleted() -> Result<()> {
    let world = World::new()?;
    let log = world.settled_claude()?;
    let (ok, text) = world.logtrim(&["sync", "--delete", "providers", "--now", DUE]);
    assert!(ok && !log.exists(), "{text}");
    assert!(!world.is_deleted("t3:main")?);
    world.reopen("main", DUE)?;
    world.say("main", 2, "assistant", "Continued in T3")?;
    world.save();
    assert_eq!(
        world.texts("t3:main")?,
        ["Asked in main", "Continued in T3"]
    );
    world.clean("2027-01-01T11:00:00Z");
    assert!(!world.is_deleted("t3:main")?);
    world.settle("main", "2027-01-02T11:00:00Z")?;
    world.clean("2027-02-01T11:00:00Z");
    assert!(world.is_deleted("t3:main")?);
    assert_eq!(
        world.texts("t3:main")?,
        ["Asked in main", "Continued in T3"]
    );
    Ok(())
}

#[test]
fn the_thirty_days_begin_anew_whenever_a_chat_is_settled_again() -> Result<()> {
    for reopened in ["2026-12-30T11:00:00Z", DUE, "2027-01-01T09:00:00Z"] {
        let world = World::new()?;
        world.family()?;
        world.settle("main", SETTLED)?;
        world.clean(JUST_BEFORE);
        assert!(world.is_there(), "one moment too early");
        world.reopen("main", reopened)?;
        world.clean("2027-01-01T11:00:00Z");
        world.clean("2027-12-09T11:00:00Z");
        assert!(world.is_there(), "reopened at {reopened}");
        world.settle("main", "2027-01-02T11:00:00Z")?;
        world.clean("2027-02-01T10:59:59.999Z");
        assert!(world.is_there(), "settled again");
        world.clean("2027-02-01T11:00:00Z");
        assert!(!world.is_there() && world.is_deleted("t3:main")?);
    }
    Ok(())
}

#[test]
fn a_reopened_thread_protects_its_log_after_removal_from_t3() -> Result<()> {
    for (reopened, keep) in [
        ("2026-12-01T10:59:59.999Z", false),
        (SETTLED, true),
        ("2026-12-01T11:00:00.001Z", true),
        ("unknown", true),
    ] {
        let world = World::new()?;
        let log = world.settled_claude()?;
        world.set("main", json!({ "unsettledAt": reopened }))?;
        world.save();
        world.delete_thread("main")?;
        let result = world.clean(DUE);
        assert_eq!(log.exists(), keep, "reopened at {reopened}: {result}");
        assert_eq!(world.texts("t3:main")?, ["Asked in main"]);
    }
    Ok(())
}

#[test]
fn a_reopening_in_t3s_deletion_record_overrides_an_older_save() -> Result<()> {
    let world = World::new()?;
    let log = world.settled_claude()?;
    world.reopen("main", SETTLED)?;
    world.delete_thread("main")?;
    world.save();
    world.t3.execute(
        "DELETE FROM orchestration_v2_projection_threads WHERE thread_id = 'main'",
        [],
    )?;
    world.clean(DUE);
    assert!(log.exists());
    Ok(())
}

#[test]
fn every_thread_sharing_a_log_must_have_finished_before_removal() -> Result<()> {
    let world = World::new()?;
    let log = world.claude(CLAUDE, &[claude_line(1, "user", "Asked in main")])?;
    for id in ["main", "other"] {
        world.thread(id)?;
        world.ran(id, "claudeAgent", CLAUDE)?;
        world.settle(id, SETTLED)?;
    }
    world.save();
    world.reopen("other", SETTLED)?;
    world.save();
    world.t3.execute(
        "DELETE FROM orchestration_v2_projection_threads WHERE thread_id IN ('main', 'other')",
        [],
    )?;
    world.clean(DUE);
    assert!(log.exists());
    Ok(())
}

#[test]
fn the_wait_starts_on_the_day_t3_code_settled_the_chat_by_itself() -> Result<()> {
    let world = World::new()?;
    world.family()?;
    world.settle_by_itself("main", SETTLED, "2026-12-08T11:00:00.000Z")?;
    world.clean("2026-12-08T12:00:00Z");
    world.clean("2027-01-07T10:59:59.999Z");
    assert!(world.is_there(), "one moment too early");
    world.clean("2027-01-07T11:00:00Z");
    assert!(!world.is_there() && world.is_deleted("t3:main")?);
    Ok(())
}

#[test]
fn only_the_last_time_a_chat_was_settled_counts() -> Result<()> {
    let world = World::new()?;
    world.family()?;
    world.settle_by_itself("main", SETTLED, "2026-12-08T11:00:00.000Z")?;
    world.reopen("main", "2026-12-09T11:00:00Z")?;
    world.clean("2027-01-09T11:00:00Z");
    assert!(world.is_there(), "reopened");
    world.settle("main", "2027-01-10T11:00:00Z")?;
    world.clean("2027-02-09T10:59:59.999Z");
    assert!(world.is_there(), "settled by hand");
    world.settle_by_itself("main", "2027-01-11T11:00:00Z", "2027-01-18T11:00:00.000Z")?;
    world.clean("2027-02-17T10:59:59.999Z");
    assert!(world.is_there(), "settled by itself again");
    world.clean("2027-02-17T11:00:00Z");
    assert!(!world.is_there());
    Ok(())
}

#[test]
fn what_t3_code_did_not_do_to_this_chat_does_not_delay_it() -> Result<()> {
    let world = World::new()?;
    world.family()?;
    world.settle("main", SETTLED)?;
    let later = "2026-12-31T10:00:00.000Z";
    world.command("main", "thread.auto-settle", later, "rejected")?;
    world.command("main", "thread.visit", later, "accepted")?;
    world.command("stays", "thread.auto-settle", later, "accepted")?;
    world.clean(JUST_BEFORE);
    assert!(world.is_there(), "one moment too early");
    world.clean(DUE);
    assert!(!world.is_there());
    Ok(())
}

#[test]
fn archiving_counts_like_settling_and_undoing_it_like_reopening() -> Result<()> {
    let world = World::new()?;
    world.family()?;
    let archive = |at: Option<&str>| {
        let sql = "UPDATE orchestration_v2_projection_threads SET archived_at = ?1
                   WHERE thread_id = 'main'";
        world.t3.execute(sql, [at])
    };
    archive(Some(SETTLED))?;
    world.clean(JUST_BEFORE);
    archive(None)?;
    world.clean(DUE);
    assert!(world.is_there());
    archive(Some("2027-01-01T00:00:00Z"))?;
    world.clean("2027-01-30T23:59:59.999Z");
    assert!(world.is_there());
    world.clean("2027-01-31T00:00:00Z");
    assert!(!world.is_there());
    Ok(())
}

#[test]
fn thirty_days_are_as_long_in_every_time_zone() -> Result<()> {
    let cases = [
        (
            "America/New_York",
            "2027-03-10T05:00:00.000Z",
            "2027-04-09T04:59:59.999Z",
            "2027-04-09T05:00:00Z",
        ),
        (
            "Europe/Berlin",
            "2027-03-24T22:59:59.999Z",
            "2027-04-23T22:59:59.998Z",
            "2027-04-23T22:59:59.999Z",
        ),
        (
            "Europe/Berlin",
            "2027-10-28T00:00:00.000Z",
            "2027-11-26T23:59:59.999Z",
            "2027-11-27T00:00:00Z",
        ),
        (
            "Pacific/Kiritimati",
            "2026-12-31T23:59:59.999Z",
            "2027-01-30T23:59:59.998Z",
            "2027-01-31T13:59:59.999+14:00",
        ),
    ];
    for (zone, settled, early, due) in cases {
        let mut world = World::new()?;
        world.zone = Some(zone);
        world.family()?;
        world.settle("main", settled)?;
        world.clean(early);
        assert!(world.is_there(), "{zone} {settled}");
        world.clean(due);
        assert!(!world.is_there(), "{zone} {settled}");
    }
    Ok(())
}

#[test]
fn a_clock_that_is_wrong_for_a_night_does_no_harm() -> Result<()> {
    let world = World::new()?;
    world.family()?;
    world.settle("main", SETTLED)?;
    world.clean("1970-01-01T00:00:01Z");
    world.clean("2026-12-05T04:00:00Z");
    world.clean("2026-12-31T04:00:00Z");
    world.clean("2026-12-02T04:00:00Z");
    assert!(world.is_there());
    let archived: bool = world.codex.query_row(
        "SELECT archived FROM threads WHERE id = ?1",
        [CODEX],
        |row| row.get(0),
    )?;
    assert!(!archived);
    world.clean(DUE);
    assert!(!world.is_there());
    let texts = world.texts("t3:main")?;
    let text = world.clean("2026-12-01T04:00:00Z");
    assert!(text.contains("1 chats had been deleted before"), "{text}");
    assert_eq!(world.texts("t3:main")?, texts);
    world.thread("late")?;
    world.settle("late", "2027-12-01T11:00:00Z")?;
    world.clean("2026-12-20T04:00:00Z");
    assert!(!world.is_deleted("t3:late")?);
    Ok(())
}

#[test]
fn a_claude_branch_after_its_thread_is_gone_cannot_replace_the_saved_text() -> Result<()> {
    let world = World::new()?;
    world.thread("main")?;
    world.ran("main", "claudeAgent", CLAUDE)?;
    world.say("main", 2, "assistant", "The first answer")?;
    let line = |second, who, text: &str| {
        let mut record: Value = serde_json::from_str(&claude_line(second, who, text)).unwrap();
        record["uuid"] = json!(second.to_string());
        record["parentUuid"] = if who == "user" {
            Value::Null
        } else {
            json!((second - 1).to_string())
        };
        format!("{record}\n")
    };
    world.claude(
        CLAUDE,
        &[
            line(1, "user", "Asked in main"),
            line(2, "assistant", "The first answer"),
        ],
    )?;
    world.save();
    world.delete_thread("main")?;
    world.save();
    world.claude(
        CLAUDE,
        &[
            line(1, "user", "Asked in main"),
            line(2, "assistant", "The first answer"),
            line(4, "user", "Asked in main"),
            line(5, "assistant", "Another answer instead"),
        ],
    )?;
    for _ in 0..2 {
        world.save();
        let texts = world.texts(&format!("claude:{CLAUDE}"))?;
        assert_eq!(texts, ["Asked in main", "The first answer"]);
    }
    Ok(())
}

#[test]
fn two_chats_that_can_not_be_joined_go_on_apart() -> Result<()> {
    let world = World::new()?;
    let other = CLAUDE.replace("c1", "c2");
    for id in [CLAUDE, &other] {
        world.claude(id, &[claude_line(1, "user", &format!("Asked in {id}"))])?;
        subagent(&world, id, &[claude_line(2, "assistant", "Looked")])?;
    }
    world.save();
    for id in [CLAUDE, &other] {
        fs::remove_dir_all(world.claude_path(id).with_extension(""))?;
    }
    world.save();
    assert!(world.is_deleted(&format!("claude:agent-a1@{CLAUDE}"))?);
    world.thread("main")?;
    world.ran("main", "claudeAgent", CLAUDE)?;
    world.ran("main", "claudeAgent", &other)?;
    for (n, id) in [CLAUDE, &other].into_iter().enumerate() {
        let mut log = fs::read_to_string(world.claude_path(id))?;
        log += &claude_line(20 + n as u32, "assistant", &format!("News in {id}"));
        fs::write(world.claude_path(id), log)?;
    }
    for _ in 0..2 {
        world.save();
        for id in [CLAUDE, &other] {
            let texts = world.texts(&format!("claude:{id}"))?;
            let news = format!("News in {id}");
            assert!(!texts.contains(&news), "{texts:?}");
        }
        let thread = world.texts("t3:main")?;
        assert_eq!(thread.iter().filter(|t| *t == "Asked in main").count(), 1);
    }
    let before = [CLAUDE, &other].map(|id| world.texts(&format!("claude:{id}")).unwrap());
    world.settle("main", SETTLED)?;
    world.clean("2027-06-01T00:00:00Z");
    assert!(!world.is_deleted("t3:main")? && world.claude_path(CLAUDE).exists());
    assert!(world.claude_path(&other).exists());
    let after = [CLAUDE, &other].map(|id| world.texts(&format!("claude:{id}")).unwrap());
    assert_eq!(after, before);
    Ok(())
}

#[test]
fn the_last_original_of_a_store_is_marked_by_the_next_run() -> Result<()> {
    let world = World::new()?;
    let last = world.claude_path("stays");
    world.save();
    {
        let _guard = SPAWN.write().unwrap();
        Writer::open(&world.db())?.mark_checked(&"claude:stays".parse()?, 1)?;
    }
    fs::remove_file(last)?;
    world.save();
    assert!(world.is_deleted("claude:stays")?);
    Ok(())
}

#[test]
fn a_provider_rewrite_does_not_override_the_settled_t3_transcript() -> Result<()> {
    let world = World::new()?;
    let log = world.settled_claude()?;
    fs::write(&log, claude_line(1, "user", "Only in the provider"))?;
    world.clean(DUE);
    assert!(!log.exists());
    assert!(world.is_deleted("t3:main")?);
    assert_eq!(world.texts("t3:main")?, ["Asked in main"]);
    Ok(())
}

#[test]
fn a_log_that_was_only_touched_is_deleted_a_night_later_at_the_latest() -> Result<()> {
    let world = World::new()?;
    world.thread("main")?;
    world.ran("main", "claudeAgent", CLAUDE)?;
    let no_time = claude_line(1, "user", "Asked in main").replace("\"timestamp\"", "\"t\"");
    let log = world.claude(CLAUDE, &[no_time, claude_line(2, "assistant", "Hi")])?;
    let touch = |second| -> Result<()> {
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(second);
        Ok(fs::File::options()
            .append(true)
            .open(&log)?
            .set_modified(time)?)
    };
    touch(1_790_000_000)?;
    world.settle("main", SETTLED)?;
    world.save();
    touch(1_790_000_100)?;
    world.logtrim(&["sync", "--delete", "providers-and-t3", "--now", DUE]);
    world.clean("2027-01-01T11:00:00Z");
    assert!(!log.exists());
    assert!(has(&world.texts("t3:main")?, "Asked in main"));
    Ok(())
}

#[test]
fn a_status_change_alone_removes_and_restores_a_reply_on_sync() -> Result<()> {
    let world = World::new()?;
    world.thread("main")?;
    world.say("main", 2, "assistant", "Here is part of it")?;
    world.t3.execute_batch(
        "INSERT INTO orchestration_v2_projection_runs VALUES ('main','interrupted','run','{}');
         UPDATE orchestration_v2_projection_messages SET run_id='run' WHERE role='assistant';",
    )?;
    world.save();
    let full = ["Asked in main", "Here is part of it"];
    assert_eq!(world.texts("t3:main")?, full);
    world.t3.execute(
        "UPDATE orchestration_v2_projection_runs SET status='rolled_back'",
        [],
    )?;
    world.save();
    world.save();
    assert_eq!(world.texts("t3:main")?, full[..1]);
    world.t3.execute(
        "UPDATE orchestration_v2_projection_runs SET status='interrupted'",
        [],
    )?;
    world.save();
    assert_eq!(world.texts("t3:main")?, full);
    Ok(())
}

#[test]
fn cleanup_keeps_originals_if_saved_references_are_damaged() -> Result<()> {
    let world = World::new()?;
    world.family()?;
    world.settle("main", SETTLED)?;
    world.save();
    let db = Connection::open(world.db())?;
    db.execute_batch("UPDATE blocks SET body=x'00'")?;
    drop(db);
    let (ok, _) = world.logtrim(&["sync", "--delete", "providers-and-t3", "--now", DUE]);
    assert!(!ok);
    assert!(world.is_there());
    Ok(())
}

#[test]
fn config_and_one_run_overrides_use_the_same_cutoff_in_report_and_delete() -> Result<()> {
    let world = World::new()?;
    world.family()?;
    world.settle("main", SETTLED)?;
    let config = world.home().join(".config/yapstash/config.toml");
    fs::create_dir_all(config.parent().unwrap())?;
    fs::write(config, "[cleanup]\nretention_seconds = 10")?;
    world.save();
    let run = |args: &[&str]| {
        world.logtrim(&[&["sync", "--now", "2026-12-01T11:00:10Z"][..], args].concat())
    };
    let (ok, text) = run(&[
        "--report",
        "--delete",
        "providers-and-t3",
        "--guardian-review-seconds",
        "5",
    ]);
    assert!(
        ok && text.contains("1 chats would be deleted")
            && text.contains("Retention in seconds: finished chats 10, Codex guardian reviews 5.")
            && world.is_there(),
        "{text}"
    );
    let (ok, text) = run(&["--report", "--delete", "providers-and-t3"]);
    assert!(
        ok && text.contains("1 chats would be deleted") && text.contains("guardian reviews 86400."),
        "{text}"
    );
    assert!(!run(&["--delete", "providers-and-t3", "--retention-seconds", "0"]).0);
    for mode in [&["--report"][..], &[]] {
        let (ok, text) = run(&[
            mode,
            &["--delete", "providers-and-t3", "--retention-seconds", "11"],
        ]
        .concat());
        assert!(ok && text.contains("0 chats") && world.is_there(), "{text}");
    }
    assert!(run(&["--delete", "providers-and-t3"]).0 && !world.is_there());
    Ok(())
}

#[test]
fn both_provider_logs_follow_the_t3_owner_even_with_unrecognized_text() -> Result<()> {
    let world = World::new()?;
    world.family()?;
    world.settle("main", SETTLED)?;
    let new = json!({ "type": "assistant_v2", "timestamp": date(2),
        "message": { "content": "Provider only" } });
    world.claude(CLAUDE, &[format!("{new}\n")])?;
    world.save();
    let (ok, text) = world.logtrim(&[
        "sync",
        "--report",
        "--delete",
        "providers-and-t3",
        "--now",
        DUE,
    ]);
    assert!(ok && text.contains("1 chats would be deleted"), "{text}");
    assert!(world.is_there());
    world.clean(DUE);
    assert!(!world.is_there());
    assert_eq!(world.texts("t3:main")?, ["Asked in main"]);
    Ok(())
}

#[test]
fn standalone_sessions_stay_even_if_their_copies_have_different_messages() -> Result<()> {
    let world = World::new()?;
    for (log, folder) in [
        (
            world.claude(CLAUDE, &[claude_line(1, "user", "Blue")])?,
            ".claude/projects/-second",
        ),
        (
            world.codex_log(CODEX, &["Blue"])?,
            ".codex/archived_sessions",
        ),
    ] {
        let other = world.home().join(folder).join(log.file_name().unwrap());
        fs::create_dir_all(other.parent().unwrap())?;
        fs::write(&other, fs::read_to_string(&log)?.replace("Blue", "Green"))?;
        world.save();
        world.clean(DUE);
        assert!(fs::read_to_string(&log)?.contains("Blue"));
        assert!(fs::read_to_string(&other)?.contains("Green"));
    }
    Ok(())
}

#[test]
fn a_subagent_remains_linked_when_the_launcher_is_gone() -> Result<()> {
    let world = World::new()?;
    world.thread("main")?;
    world.ran("main", "claudeAgent", CLAUDE)?;
    world.claude(CLAUDE, &[claude_line(1, "user", "Asked in main")])?;
    let launcher = subagent(&world, CLAUDE, &[claude_line(1, "user", "Start")])?;
    let call = json!({"type":"assistant","timestamp":date(3),"message":{"content":[
        {"type":"tool_use","id":"t1","name":"SubagentHandback","input":{"message":"Found it"}}]}});
    let child = launcher.with_file_name("agent-b.jsonl");
    fs::write(
        &child,
        format!("{}{call}\n", claude_line(2, "user", "Find it")),
    )?;
    fs::write(
        launcher.with_file_name("agent-b.meta.json"),
        r#"{"parentAgentId":"a1"}"#,
    )?;
    world.settle("main", SETTLED)?;
    world.save();
    fs::remove_file(launcher)?;
    world.logtrim(&["sync", "--delete", "providers-and-t3", "--now", DUE]);
    world.clean(DUE);
    assert!(!child.exists());
    assert!(world.texts(&format!("claude:agent-b@{CLAUDE}"))?.is_empty());
    Ok(())
}

#[test]
fn git_changes_without_messages_survive_removal_of_the_thread() -> Result<()> {
    let world = World::new()?;
    world.thread("main")?;
    let git = || -> Result<store::Git> {
        let db = Reader::open(&world.db())?;
        let source = db.source(&"t3:main".parse()?)?.unwrap();
        Ok(db.chat(source.chat)?.unwrap().details.git)
    };
    world.set(
        "main",
        json!({
            "branch": "fix/password=abc12345",
            "pullRequests": [{"url":"https://github.com/acme/maps/pull/1?token=discard"}]
        }),
    )?;
    world.save();
    let first = git()?;
    assert_eq!(first.branch.as_deref(), Some("fix/password=[redacted]"));
    assert_eq!(
        json!(first.pull_requests),
        json!(["https://github.com/acme/maps/pull/1"])
    );
    world.set(
        "main",
        json!({
            "branch": "next",
            "pullRequests": [{"url":"https://github.com/acme/maps/pull/2"}]
        }),
    )?;
    world.save();
    let latest = git()?;
    assert_eq!(latest.branch.as_deref(), Some("next"));
    assert_eq!(
        json!(latest.pull_requests),
        json!(["https://github.com/acme/maps/pull/2"])
    );
    world.delete_thread("main")?;
    world.save();
    assert!(world.is_deleted("t3:main")?);
    assert_eq!(git()?, latest);
    Ok(())
}
