use anyhow::Result;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use store::{Reader, SourceId};

const CLAUDE: &str = "c1000000-0000-4000-8000-000000000001";
const CODEX: &str = "01a00000-0000-7000-8000-000000000001";
const FINISHED: &str = "2026-12-01T11:00:00Z";
const JUST_BEFORE: &str = "2026-12-31T10:59:59.999Z";
const DUE: &str = "2026-12-31T11:00:00Z";
const DAY_AFTER: &str = "2027-01-01T11:00:00Z";
const TOKEN: &str = "a-secret-token";
const ISSUE: &str = "t3 auth session issue --scope orchestration:operate --ttl 5m --token-only";

const FAMILY: [&str; 7] = [
    "claude:c1000000-0000-4000-8000-000000000001",
    "codex:01a00000-0000-7000-8000-000000000001",
    "opencode:ses_1",
    "opencode:ses_2",
    "t3:codex-delegate",
    "t3:main",
    "t3:opencode-delegate",
];

const FAKE_CODEX: &str = r#"#!/usr/bin/python3 -I
import os, pathlib, sqlite3, sys
home, do, id = pathlib.Path(os.environ["HOME"]), sys.argv[1], sys.argv[-1]
with open(home / "../calls", "a") as calls:
    print("codex", *sys.argv[1:], "in", os.environ.get("CODEX_HOME", home), file=calls)
broken = home / "../broken"
if broken.exists() and broken.read_text() in ("", do):
    sys.exit(f"failed to {do} session")
[log] = (home / ".codex").rglob(f"rollout-*-{id}.jsonl")
with sqlite3.connect(home / ".codex/state_5.sqlite") as db:
    if do == "archive":
        (home / ".codex/archived_sessions").mkdir(exist_ok=True)
        log.rename(home / ".codex/archived_sessions" / log.name)
        db.execute("UPDATE threads SET archived = 1 WHERE id = ?", [id])
    else:
        log.unlink()
        db.execute("DELETE FROM threads WHERE id = ?", [id])
"#;
const FAKE_OPENCODE: &str = r#"#!/usr/bin/python3 -I
import os, sqlite3, sys
home = os.environ["HOME"]
with open(home + "/../calls", "a") as calls:
    print("opencode", *sys.argv[1:], "in", home, file=calls)
with sqlite3.connect(home + "/.local/share/opencode/opencode.db") as db:
    db.execute("DELETE FROM session_v2 WHERE ?1 IN (id, parent_id)", sys.argv[3:])
if os.path.exists(home + "/../error-after-delete"):
    sys.exit("failed after deleting session")
"#;
const FAKE_T3: &str = r#"#!/bin/sh
echo "t3 $* in $HOME" >> "$HOME/../calls"
echo a-secret-token
[ ! -e "$HOME/../no-token" ] || { echo "no such scope" >&2; exit 1; }
"#;

#[derive(Clone, Copy, PartialEq)]
enum T3 {
    Deletes,
    Refuses,
    Forbids,
}

struct World {
    dir: tempfile::TempDir,
    t3: Connection,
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
             CREATE TABLE orchestration_v2_projection_context_transfers (
                source_thread_id TEXT, target_thread_id TEXT, type TEXT);
             CREATE TABLE scheduled_tasks (thread_id TEXT, enabled INTEGER, thread_mode TEXT);",
        )?;
        open(".codex/state_5.sqlite")?.execute_batch(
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
                time_created INTEGER, time_updated INTEGER, data TEXT);
             INSERT INTO session_v2 (id, parent_id) VALUES
                ('ses_1', NULL), ('ses_2', 'ses_1'), ('ses_stays', NULL);",
        )?;
        let world = Self { dir, t3 };
        world.thread("open", None, "codex", "none", false)?;
        world.thread("main", None, "claudeAgent", CLAUDE, true)?;
        world.thread("codex-delegate", Some("main"), "codex", CODEX, true)?;
        world.thread("opencode-delegate", Some("main"), "opencode", "ses_1", true)?;
        world.claude_log("stays", 1)?;
        world.claude_log(CLAUDE, 1)?;
        world.codex_log(CODEX)?;
        world.codex_log(&CODEX.replace("01a", "01f"))?;
        for (name, text) in [
            ("codex", FAKE_CODEX),
            ("opencode", FAKE_OPENCODE),
            ("t3", FAKE_T3),
        ] {
            let draft = world.dir.path().join("draft");
            fs::write(&draft, text)?;
            // Another program puts it in place. A file that this one has open for writing can't
            // be run, and neither can it while another test starts something at that moment.
            let mut install = Command::new("install");
            let install = install.arg(draft).arg(world.dir.path().join(name));
            assert!(install.status()?.success());
        }
        Ok(world)
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn thread(
        &self,
        id: &str,
        parent: Option<&str>,
        driver: &str,
        log: &str,
        settled: bool,
    ) -> Result<()> {
        let thread = json!({
            "lineage": { "parentThreadId": parent,
                         "relationshipToParent": parent.map(|_| "subagent") },
            "settledOverride": settled.then_some("settled"), "settledAt": FINISHED,
        });
        self.t3.execute(
            "INSERT INTO orchestration_v2_projection_threads
             VALUES (?1, 'p', ?1, NULL, NULL, ?2, 'codex')",
            (id, thread.to_string()),
        )?;
        let native = json!({ "nativeThreadRef":
            { "driver": driver, "nativeId": log, "strength": "strong" } });
        self.t3.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads
             VALUES (?1, ?1, ?2, ?3, 'idle')",
            (id, native.to_string(), driver),
        )?;
        Ok(())
    }

    fn project(&self) -> PathBuf {
        self.home().join(".claude/projects/-code")
    }

    fn claude_log(&self, id: &str, words: usize) -> Result<()> {
        fs::create_dir_all(self.project())?;
        let line = json!({ "type": "user", "timestamp": "2026-12-01T10:00:00Z",
                           "message": { "content": "word ".repeat(words) } });
        Ok(fs::write(
            self.project().join(format!("{id}.jsonl")),
            format!("{line}\n"),
        )?)
    }

    fn direct(&self, id: &str, words: usize) -> Result<()> {
        self.claude_log(id, words)?;
        let records = self.home().join(".config/Claude/claude-code-sessions");
        fs::create_dir_all(&records)?;
        let record = json!({ "cliSessionId": id, "isArchived": true,
                             "archiveSetAtMs": 1_796_122_800_000_i64 });
        Ok(fs::write(
            records.join(format!("local_{id}.json")),
            record.to_string(),
        )?)
    }

    fn codex_log(&self, id: &str) -> Result<()> {
        let folder = self.home().join(".codex/sessions/2026/12/01");
        fs::create_dir_all(&folder)?;
        let path = folder.join(format!("rollout-2026-12-01T10-00-00-{id}.jsonl"));
        let time = "2026-12-01T10:00:00Z";
        let meta = json!({ "type": "session_meta", "timestamp": time, "payload": { "id": id } });
        let message = json!({ "type": "message", "role": "assistant",
                              "content": [{ "type": "output_text", "text": "Done" }] });
        let message = json!({ "type": "response_item", "timestamp": time, "payload": message });
        fs::write(&path, format!("{meta}\n{message}\n"))?;
        Connection::open(self.home().join(".codex/state_5.sqlite"))?.execute(
            "INSERT INTO threads VALUES (?1, ?2, NULL, 0, NULL, 0)",
            (id, path.to_str()),
        )?;
        Ok(())
    }

    fn command(&self, now: &str, more: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_logtrim"));
        command
            .env("HOME", self.home())
            .env_remove("XDG_CONFIG_HOME");
        command.args(["sync", "--now", now]).args(more);
        command.arg("--home").arg(self.home());
        command.arg("--db").arg(self.dir.path().join("chats.db"));
        for name in ["codex", "opencode", "t3"] {
            let variable = format!("LOGTRIM_{}", name.to_uppercase());
            command.env(variable, self.dir.path().join(name));
        }
        command.env("CODEX_HOME", "/elsewhere");
        command
    }

    fn clean(&self, now: &str, more: &[&str]) -> Result<(bool, String)> {
        said(self.command(now, &[&["--delete", "providers-and-t3"][..], more].concat()))
    }

    fn originals(&self) -> Result<BTreeSet<String>> {
        let mut all = BTreeSet::new();
        for store in extract::open(&self.home())? {
            all.extend(store.list()?.into_iter().map(|found| found.id.to_string()));
        }
        Ok(all)
    }

    fn calls(&self) -> Result<Vec<String>> {
        let path = self.dir.path().join("calls");
        let calls = fs::read_to_string(&path).unwrap_or_default();
        fs::write(path, "")?;
        let at = format!(" in {}", self.home().display());
        let calls = calls.lines().map(|c| c.strip_suffix(&at).expect(c).into());
        Ok(calls.collect())
    }

    fn runtime(&self, origin: &str) -> Result<()> {
        let path = self.home().join(".t3/userdata/server-runtime.json");
        Ok(fs::write(path, json!({ "origin": origin }).to_string())?)
    }

    fn start_t3(&self, does: T3) -> Result<Arc<Mutex<Vec<Value>>>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        self.runtime(&format!("http://{}", listener.local_addr()?))?;
        let database = self.home().join(".t3/userdata/statev2.sqlite");
        let commands = Arc::new(Mutex::new(vec![]));
        let seen = commands.clone();
        thread::spawn(move || {
            for client in listener.incoming() {
                let _ = serve(client.unwrap(), does, &database, &seen);
            }
        });
        Ok(commands)
    }
}

fn said(mut command: Command) -> Result<(bool, String)> {
    let out = command.output()?;
    let text = [out.stdout, out.stderr].concat();
    Ok((out.status.success(), String::from_utf8(text)?))
}

fn serve(client: TcpStream, does: T3, database: &Path, seen: &Mutex<Vec<Value>>) -> Result<()> {
    let mut client = BufReader::new(client);
    let mut head = vec![];
    loop {
        let mut line = String::new();
        anyhow::ensure!(client.read_line(&mut line)? > 0);
        match line.trim_end() {
            "" => break,
            line => head.push(line.to_owned()),
        }
    }
    let allowed = head[0] == "GET /ws?orchestrationProtocol=2 HTTP/1.1"
        && head.contains(&format!("Authorization: Bearer {TOKEN}"))
        && head.contains(&"Upgrade: websocket".into());
    if !allowed || does == T3::Forbids {
        client
            .get_mut()
            .write_all(b"HTTP/1.1 401 Unauthorized\r\n\r\n")?;
        return Ok(());
    }
    let upgrade = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n\x89\x02hi";
    client.get_mut().write_all(upgrade)?;

    let mut start = [0; 8];
    client.read_exact(&mut start)?;
    assert_eq!(start[..2], [0x81, 0x80 | 126], "a masked text");
    let mut text = vec![0; u16::from_be_bytes([start[2], start[3]]).into()];
    client.read_exact(&mut text)?;
    for (n, byte) in text.iter_mut().enumerate() {
        *byte ^= start[4 + n % 4];
    }
    let request: Value = serde_json::from_slice(&text)?;
    let thread = request["payload"]["threadId"].as_str().unwrap().to_owned();
    seen.lock().unwrap().push(request);

    let mut send = |first: u8, text: &str| -> Result<()> {
        let length = (text.len() as u16).to_be_bytes();
        let frame = [&[first, 126][..], &length, text.as_bytes()].concat();
        Ok(client.get_mut().write_all(&frame)?)
    };
    send(0x81, r#"{"_tag":"Pong"}"#)?;
    if does == T3::Refuses {
        return send(
            0x81,
            r#"{"_tag":"Exit","requestId":"1","exit":{"_tag":"Failure","cause":[{"_tag":"Fail","error":{"message":"The thread is busy"}}]}}"#,
        );
    }
    send(0x01, r#"{"_tag":"Exit","requestId":"1","exit":{"_tag":"#)?;
    send(0x80, r#""Success","value":{"sequence":41}}}"#)?;
    thread::sleep(Duration::from_millis(300));
    Connection::open(database)?.execute(
        "UPDATE orchestration_v2_projection_threads SET deleted_at = '2026-12-31T11:00:00.000Z'
         WHERE ?1 IN (thread_id, json_extract(payload_json, '$.lineage.parentThreadId'))",
        [thread],
    )?;
    Ok(())
}

#[test]
fn provider_cleanup_preserves_the_entire_t3_family_without_a_server() -> Result<()> {
    let world = World::new()?;
    let before = world.originals()?;
    let providers = ["--delete", "providers"];
    let (ok, text) = said(world.command(JUST_BEFORE, &providers))?;
    assert!(ok, "{text}");
    assert_eq!(world.originals()?, before);
    let (ok, preview) = said(world.command(DUE, &["--report"]))?;
    assert!(
        ok && preview.contains("4 provider sessions would be deleted"),
        "{preview}"
    );
    let (ok, explicit) = said(world.command(DUE, &["--delete", "providers", "--report"]))?;
    assert!(ok, "{explicit}");
    assert_eq!(preview, explicit);
    assert_eq!(world.originals()?, before);
    assert!(world.calls()?.is_empty());

    let (ok, text) = said(world.command(DUE, &providers))?;
    assert!(ok, "{text}");
    assert!(
        text.contains("4 provider sessions were deleted. T3 Code threads stay."),
        "{text}"
    );
    let mut expected = before;
    for id in FAMILY.iter().filter(|id| !id.starts_with("t3:")) {
        assert!(expected.remove(*id));
    }
    assert_eq!(world.originals()?, expected);
    let calls = world.calls()?;
    assert!(calls.contains(&format!("codex delete --force {CODEX}")));
    assert!(calls.contains(&"opencode session delete ses_1".to_string()));
    assert!(!calls.iter().any(|c| c.starts_with("t3 ")));

    let (ok, text) = said(world.command(DAY_AFTER, &providers))?;
    assert!(
        ok && text.contains("0 provider sessions were deleted"),
        "{text}"
    );
    assert!(world.calls()?.is_empty());
    assert_eq!(world.originals()?, expected);
    world.thread("new", None, "claudeAgent", "new", true)?;
    world.claude_log("new", 1)?;
    let (ok, text) = said(world.command(DAY_AFTER, &["--delete", "providers", "--at-most", "1"]))?;
    assert!(ok && !text.contains("more are due"), "{text}");
    expected.insert("t3:new".into());
    assert_eq!(world.originals()?, expected);
    Ok(())
}

#[test]
fn interrupted_provider_cleanup_reports_progress_and_resumes_without_t3() -> Result<()> {
    let world = World::new()?;
    world.thread("other", None, "claudeAgent", "other", true)?;
    world.claude_log("other", 1)?;
    let mut originals = world.originals()?;
    let broken = world.dir.path().join("broken");
    fs::write(&broken, "delete")?;
    let providers = ["--delete", "providers"];
    let (ok, text) = said(world.command(DUE, &providers))?;
    assert!(!ok && text.contains("failed to delete session"), "{text}");
    assert!(text.contains("Cleanup stopped for chat"), "{text}");
    assert!(text.contains("Completed groups freed"), "{text}");
    let left = world.originals()?;
    assert!(!left.contains("claude:other"));
    assert!(left.contains(&format!("codex:{CODEX}")));
    assert!(originals.difference(&left).all(|id| !id.starts_with("t3:")));

    fs::remove_file(broken)?;
    let (ok, text) = said(world.command(DAY_AFTER, &providers))?;
    assert!(ok, "{text}");
    originals.retain(|id| {
        id.starts_with("t3:") || (id != "claude:other" && !FAMILY.contains(&id.as_str()))
    });
    assert_eq!(world.originals()?, originals);
    assert!(!world.calls()?.iter().any(|c| c.starts_with("t3 ")));
    Ok(())
}

#[test]
fn the_apps_delete_their_own_chats() -> Result<()> {
    let world = World::new()?;
    let commands = world.start_t3(T3::Deletes)?;
    let empty = world.home().join(".codex/visualizations").join(CODEX);
    fs::create_dir_all(&empty)?;

    let (ok, text) = world.clean(JUST_BEFORE, &[])?;
    assert!(ok && text.contains("0 chats were deleted"), "{text}");
    assert!(world.calls()?.is_empty());

    let (ok, text) = world.clean(DUE, &[])?;
    assert!(ok && text.contains("4 chats were deleted"), "{text}");
    assert!(text.contains("T3 Code deleted 3 threads."), "{text}");
    // T3 deletes the delegates with the thread, and OpenCode the child with its session.
    let calls = world.calls()?;
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[0], format!("codex archive {CODEX}"));
    assert_eq!(calls[1], ISSUE);
    let others: BTreeSet<_> = calls[2..].iter().cloned().collect();
    let expected = [
        format!("codex delete --force {CODEX}"),
        "opencode session delete ses_1".into(),
    ];
    assert_eq!(others, BTreeSet::from(expected));
    let commands = commands.lock().unwrap();
    let [command] = &commands[..] else {
        panic!("{commands:?}")
    };
    let id = command["payload"]["commandId"].as_str().unwrap();
    assert_eq!(id.len(), 36);
    let expected = json!({ "_tag": "Request", "id": "1", "tag": "orchestration.dispatchCommand",
        "headers": [],
        "payload": { "type": "thread.delete", "commandId": id, "threadId": "main" } });
    assert_eq!(*command, expected);

    let left = world.originals()?;
    assert_eq!(left.len(), 4, "{left:?}");
    assert!(FAMILY.iter().all(|id| !left.contains(*id)), "{left:?}");
    assert!(!empty.exists());
    let sql = "SELECT count(*) FROM orchestration_v2_projection_threads";
    assert_eq!(world.t3.query_row(sql, [], |r| r.get::<_, i64>(0))?, 4);
    let (ok, text) = world.clean(DAY_AFTER, &[])?;
    assert!(
        ok && text.contains("4 chats had been deleted before"),
        "{text}"
    );
    assert!(world.calls()?.is_empty());
    Ok(())
}

#[test]
fn a_program_that_fails_leaves_its_chat_where_it_is() -> Result<()> {
    let world = World::new()?;
    world.start_t3(T3::Deletes)?;
    let broken = world.dir.path().join("broken");
    fs::write(&broken, "")?;
    let (ok, text) = world.clean(DUE, &[])?;
    assert!(!ok && text.contains("0 chats were deleted"), "{text}");
    assert!(
        text.contains("failed to archive session") && text.contains(CODEX),
        "{text}"
    );
    assert_eq!(world.calls()?, [format!("codex archive {CODEX}")]);
    assert!(world.originals()?.contains("t3:main"));
    let is_there =
        || Ok::<_, anyhow::Error>(world.originals()?.contains(&format!("codex:{CODEX}")));
    assert!(is_there()?);
    let db = Reader::open(&world.dir.path().join("chats.db"))?;
    let source = db.source(&SourceId::new(store::App::Codex, CODEX))?;
    assert_eq!(source.unwrap().gone_at, None);
    drop(db);

    fs::remove_file(&broken)?;
    for (program, why) in [
        ("/missing/codex", "cannot run /missing/codex"),
        ("true", "could not confirm archive"),
    ] {
        let mut command = world.command(DUE, &["--delete", "providers-and-t3"]);
        command.env("LOGTRIM_CODEX", program);
        let (ok, text) = said(command)?;
        assert!(!ok && text.contains(why), "{text}");
        assert!(is_there()?);
    }

    fs::write(&broken, "delete")?;
    let (ok, text) = world.clean(DUE, &[])?;
    assert!(!ok && text.contains("failed to delete session"), "{text}");
    assert!(text.contains("T3 Code deleted 3 threads."), "{text}");
    assert!(text.contains("Cleanup finished for 0 chats."), "{text}");
    assert!(!text.contains("That freed"), "{text}");
    assert!(is_there()?);
    fs::remove_file(broken)?;
    let (ok, text) = world.clean(DAY_AFTER, &[])?;
    assert!(ok && text.contains("T3 Code deleted 0 threads."), "{text}");
    let left = world.originals()?;
    assert!(FAMILY.iter().all(|id| !left.contains(*id)), "{left:?}");
    Ok(())
}

#[test]
fn a_delete_that_reports_an_error_after_removing_the_last_original_counts() -> Result<()> {
    let world = World::new()?;
    world.thread("extra", None, "opencode", "ses_stays", true)?;
    world.start_t3(T3::Deletes)?;
    fs::write(world.dir.path().join("error-after-delete"), "")?;
    let (ok, text) = world.clean(DUE, &["--only", "t3:extra"])?;
    assert!(
        !ok && text.contains("failed after deleting session"),
        "{text}"
    );
    let left = world.originals()?;
    assert!(!left.contains("t3:extra") && !left.contains("opencode:ses_stays"));
    assert!(text.contains("1 chats were deleted"), "{text}");
    assert!(!text.contains("Not deleted:"), "{text}");
    Ok(())
}

#[test]
fn when_t3_refuses_deletion_both_t3_and_standalone_chats_stay() -> Result<()> {
    type Prepare = fn(&World) -> Result<()>;
    let cases: &[(&str, Prepare)] = &[
        ("T3 Code is not running", |_| Ok(())),
        ("T3 Code is not running", |w| {
            let address = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
            w.runtime(&format!("http://{address}/"))
        }),
        ("T3 Code refused: The thread is busy", |w| {
            w.start_t3(T3::Refuses).map(drop)
        }),
        ("T3 Code refused the connection: HTTP/1.1 401", |w| {
            w.start_t3(T3::Forbids).map(drop)
        }),
        ("no such scope", |w| {
            fs::write(w.dir.path().join("no-token"), "")?;
            w.start_t3(T3::Deletes).map(drop)
        }),
    ];
    for (why, prepare) in cases {
        let world = World::new()?;
        world.direct("direct", 1)?;
        prepare(&world)?;
        let (ok, text) = world.clean(DUE, &[])?;
        assert!(
            !ok && text.contains("0 chats were deleted"),
            "{why}: {text}"
        );
        let line = text.lines().find(|line| line.contains("t3:main"));
        assert!(line.is_some_and(|line| line.contains(why)), "{why}: {text}");
        assert!(!text.contains(TOKEN), "{text}");
        let left = world.originals()?;
        assert!(FAMILY.iter().all(|id| left.contains(*id)), "{why}");
        assert!(left.contains("claude:direct"));
    }
    Ok(())
}

#[test]
fn what_at_most_leaves_is_told() -> Result<()> {
    let world = World::new()?;
    world.start_t3(T3::Deletes)?;
    for n in 1..=4 {
        let id = format!("due{n}");
        world.thread(&id, None, "claudeAgent", &id, true)?;
        world.claude_log(&id, n * 1000)?;
    }
    world.clean(JUST_BEFORE, &[])?;
    let (ok, text) = world.clean(DUE, &["--at-most", "2", "--report"])?;
    assert!(ok && text.contains("2 chats would be deleted"), "{text}");
    assert!(text.contains("3 more are due and would be left"), "{text}");
    let (ok, text) = world.clean(DUE, &["--at-most", "2"])?;
    assert!(ok && text.contains("2 chats were deleted"), "{text}");
    assert!(text.contains("3 more are due and were left"), "{text}");
    let left = world.originals()?;
    let has = |n: u32| left.contains(&format!("claude:due{n}"));
    assert!(has(1) && has(2) && !has(3) && !has(4) && left.contains("t3:main"));
    Ok(())
}
