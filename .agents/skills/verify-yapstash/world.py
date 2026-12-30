import json
import sqlite3
import socketserver
import struct
import threading
import time
from datetime import datetime, timedelta, timezone

DOCKER = "d0c4e000-0000-4000-8000-000000000001"
LOCK = "10c45c00-0000-4000-8000-000000000002"
RECENT = "4ece4700-0000-4000-8000-000000000003"
TERMINAL = "7e4a1000-0000-4000-8000-000000000004"
WALLPAPER = "a11ba9e0-0000-4000-8000-000000000005"
DELEGATE = "01a00000-0000-7000-8000-000000000001"
EXEC = "01a00000-0000-7000-8000-000000000002"
FORK = "01a00000-0000-7000-8000-000000000003"
TIP = "01a00000-0000-7000-8000-000000000004"
PORTS_REPLY = "Ports 22 and 443 are open."
TOKEN = "verification-token"
PASSWORD = "not-a-real-pw-42"
TOOL_OUTPUT = "TOOL-OUTPUT-THAT-IS-NEVER-SAVED"
THINKING = "THINKING-THAT-IS-NEVER-SAVED"

T3_DB = ".t3/userdata/statev2.sqlite"
CODEX_DB = ".codex/state_5.sqlite"
CODEX_LIST = ".codex/sqlite/codex.db"
OPENCODE_DB = ".local/share/opencode/opencode.db"


def ago(days, minutes=0):
    return datetime.now(timezone.utc) - timedelta(days=days, minutes=minutes)


def iso(when):
    return when.strftime("%Y-%m-%dT%H:%M:%S.") + f"{when.microsecond // 1000:03}Z"


def ms(when):
    return int(when.timestamp() * 1000)


def database(home, path):
    path = home / path
    path.parent.mkdir(parents=True, exist_ok=True)
    db = sqlite3.connect(path, timeout=30, isolation_level=None)
    return db


def lines(path, records):
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "a") as log:
        for record in records:
            print(json.dumps(record), file=log)


def claude_path(home, session):
    [path] = (home / ".claude/projects").rglob(f"{session}.jsonl")
    return path


class World:
    def __init__(self, home):
        self.home = home
        self.t3 = database(home, T3_DB)
        self.codex = database(home, CODEX_DB)
        self.opencode = database(home, OPENCODE_DB)

    def tables(self):
        self.t3.executescript(
            """
            CREATE TABLE projection_projects (project_id TEXT PRIMARY KEY, title TEXT NOT NULL);
            CREATE TABLE orchestration_command_receipts (command_id TEXT PRIMARY KEY, aggregate_kind TEXT,
                aggregate_id TEXT, command_type TEXT, accepted_at TEXT, status TEXT);
            CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY,
                project_id TEXT, title TEXT, archived_at TEXT, deleted_at TEXT, payload_json TEXT,
                default_provider TEXT);
            CREATE TABLE orchestration_v2_projection_run_attempts (attempt_id TEXT PRIMARY KEY,
                thread_id TEXT, provider TEXT, payload_json TEXT);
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
            CREATE TABLE scheduled_tasks (thread_id TEXT, enabled INTEGER, thread_mode TEXT);
            INSERT INTO projection_projects VALUES ('homelab', 'Homelab'), ('desk', 'Desk setup');
            """
        )
        self.codex.executescript(
            """
            CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, name TEXT,
                archived INTEGER, archived_at INTEGER, is_pinned INTEGER DEFAULT 0, source TEXT);
            """
        )
        database(self.home, CODEX_LIST).executescript(
            """
            CREATE TABLE local_thread_catalog (host_id TEXT, thread_id TEXT,
                missing_candidate INTEGER);
            CREATE TABLE local_thread_catalog_sync_state (host_id TEXT PRIMARY KEY,
                last_full_reconciled_at INTEGER);
            INSERT INTO local_thread_catalog_sync_state VALUES ('local', 1);
            """
        )
        for table in ["session_v2", "session"]:
            self.opencode.executescript(
                f"""
                CREATE TABLE {table} (id TEXT PRIMARY KEY, project_id TEXT, parent_id TEXT,
                    title TEXT, directory TEXT, model TEXT, time_archived INTEGER,
                    tokens_input INTEGER DEFAULT 0, tokens_output INTEGER DEFAULT 0,
                    tokens_reasoning INTEGER DEFAULT 0, tokens_cache_read INTEGER DEFAULT 0,
                    tokens_cache_write INTEGER DEFAULT 0);
                """
            )
        self.opencode.executescript(
            """
            -- Give VACUUM some space to recover even on this tiny database.
            CREATE TABLE discarded (data BLOB);
            INSERT INTO discarded VALUES (zeroblob(524288));
            DROP TABLE discarded;
            CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
                seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);
            CREATE TABLE session_part (message_id TEXT, session_id TEXT, ordinal INTEGER,
                type TEXT, time_created INTEGER, time_updated INTEGER, data TEXT,
                PRIMARY KEY (message_id, ordinal));
            CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER,
                time_updated INTEGER, data TEXT);
            CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT,
                time_created INTEGER, time_updated INTEGER, data TEXT);
            """
        )

    def thread(self, id, project, title, driver, log, settled=None, parent=None):
        payload = {
            "lineage": {
                "parentThreadId": parent,
                "relationshipToParent": "subagent" if parent else None,
            },
            "modelSelection": {"instanceId": driver, "model": "invented-model"},
            "settledOverride": "settled" if settled else None,
            "settledAt": iso(settled) if settled else None,
        }
        self.t3.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (?, ?, ?, NULL, NULL, ?, ?)",
            [id, project, title, json.dumps(payload), driver],
        )
        native = {
            "createdAt": iso(ago(42)),
            "nativeThreadRef": {"driver": driver, "nativeId": log, "strength": "strong"},
        }
        self.t3.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES (?, ?, ?, ?, 'idle')",
            [f"pt-{id}", id, json.dumps(native), driver],
        )

    def t3_says(self, thread, n, role, text, when, native=None, by="user"):
        id = f"{thread}-m{n}"
        message = {"text": text, "createdBy": by}
        self.t3.execute(
            "INSERT INTO orchestration_v2_projection_messages VALUES (?, ?, ?, ?, ?, ?, NULL)",
            [id, thread, role, iso(when), iso(when), json.dumps(message)],
        )
        item = {"messageId": id}
        if native:
            item["nativeItemRef"] = native
        self.t3.execute(
            "INSERT INTO orchestration_v2_projection_turn_items"
            " VALUES (?, ?, ?, ?, ?, 'completed', ?, ?, NULL)",
            [f"item-{id}", thread, f"pt-{thread}", n, f"{role}_message", iso(when),
             json.dumps(item)],
        )

    def claude(self, session, cwd, turns, title=None):
        path = self.home / ".claude/projects" / cwd.replace("/", "-") / f"{session}.jsonl"
        records = [{"type": "custom-title", "customTitle": title}] if title else []
        parent = None
        for n, (role, content, when) in enumerate(turns, 1):
            uuid = f"{session[:8]}-u{n}"
            message = {"role": role, "content": content}
            if role == "assistant":
                message |= {
                    "id": f"msg_{session[:8]}_{n}",
                    "model": "invented-model",
                    "usage": {"input_tokens": 100, "output_tokens": 20},
                }
            records.append(
                {"type": role, "uuid": uuid, "parentUuid": parent, "sessionId": session,
                 "cwd": cwd, "timestamp": iso(when), "message": message}
            )
            parent = uuid
        lines(path, records)

    def claude_app(self, session, archived=None):
        record = {"sessionId": f"local_{session}", "cliSessionId": session, "isArchived": False}
        if archived:
            record |= {"isArchived": True, "archiveSetAtMs": ms(archived)}
        path = self.home / f".config/Claude/claude-code-sessions/a/b/local_{session}.json"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(record))

    def codex_log(self, id, cwd, turns, source, name=None, *, base=None, copy_from=None):
        start = turns[0][2]
        path = (
            self.home
            / f".codex/sessions/{start:%Y/%m/%d}/rollout-{start:%Y-%m-%dT%H-%M-%S}-{id}.jsonl"
        )
        meta = {"id": id, "cwd": cwd, "source": source, "thread_source": "user"}
        start_at = 0
        if base:
            parent, path_to_parent, start_at = base
            meta.update(forked_from_id=parent, history_base={
                "thread_id": parent, "end_ordinal_exclusive": start_at,
                "end_byte_offset": path_to_parent.stat().st_size,
            })
        if copy_from:
            parent, message_id = copy_from
            meta.update(forked_from_id=parent, parent_thread_id=parent,
                        thread_source="subagent", subagent_history_start_ordinal=2)
        records = [{"type": "session_meta", "timestamp": iso(start), "payload": meta}]
        for n, (role, text, when) in enumerate(turns, 1):
            kind = "output_text" if role == "assistant" else "input_text"
            message = {"type": "message", "role": role, "id": f"{id[-4:]}-{n}",
                       "content": [{"type": kind, "text": text}]}
            records.append({"type": "response_item", "timestamp": iso(when), "payload": message})
        if copy_from:
            records[1]["payload"]["id"] = message_id
        for ordinal, record in enumerate(records, start_at):
            record["ordinal"] = ordinal
        lines(path, records)
        self.codex.execute(
            "INSERT INTO threads VALUES (?, ?, ?, 0, NULL, 0, ?)", [id, str(path), name, source]
        )
        return id, path, start_at + len(records)

    def codex_forks(self, root, edited):
        fork = self.codex_log(FORK, "/work/homelab",
                              [("assistant", "Keep port 443 open.", ago(40, 38))], "exec", base=root)
        tip = self.codex_log(TIP, "/work/homelab",
                             [("assistant", "Restrict port 22.", ago(40, 37))], "exec", base=fork)
        child = "01a00000-0000-7000-8000-000000000005"
        reply = PORTS_REPLY.replace("22", "23") if edited else PORTS_REPLY
        self.codex_log(child, "/work/homelab",
                       [("assistant", reply, ago(40, 39)),
                        ("assistant", "Checked the firewall.", ago(40, 36))],
                       "exec", copy_from=(tip[0], f"{EXEC[-4:]}-2"))
        self.codex.execute("CREATE TABLE thread_spawn_edges (parent_thread_id TEXT, "
                           "child_thread_id TEXT PRIMARY KEY, status TEXT)")
        self.codex.execute("INSERT INTO thread_spawn_edges VALUES (?, ?, 'closed')", [tip[0], child])

    def session(self, id, title, cwd, turns):
        model = json.dumps({"id": "invented-model", "providerID": "invented"})
        self.opencode.execute(
            "INSERT INTO session_v2 (id, project_id, title, directory, model)"
            " VALUES (?, 'notes', ?, ?, ?)",
            [id, title, cwd, model],
        )
        for n, (role, text, when) in enumerate(turns, 1):
            data = {"text": text} if role == "user" else {"content": []}
            self.opencode.execute(
                "INSERT INTO session_message VALUES (?, ?, ?, ?, ?, ?, ?)",
                [f"msg_{id}_{n}", id, role, n, ms(when), ms(when), json.dumps(data)],
            )
            if role == "assistant":
                self.opencode.execute(
                    "INSERT INTO session_part VALUES (?, ?, 0, 'text', ?, ?, ?)",
                    [f"msg_{id}_{n}", id, ms(when), ms(when),
                     json.dumps({"type": "text", "text": text})],
                )

    def seed(self, forks=None):
        self.tables()
        old, recent = ago(40), ago(2)

        ask = f"Docker won't start on my laptop since the update. The login is password={PASSWORD}"
        fixed = "Fixed. The update removed the overlay2 driver, so I set the storage driver again."
        self.thread("docker", "homelab", "Fix Docker on the laptop", "claudeAgent", DOCKER, old)
        self.claude(DOCKER, "/work/homelab",
                    [("user", ask, ago(40, 30)),
                     ("assistant", [{"type": "text", "text": fixed}], ago(40, 5))])
        self.t3_says("docker", 1, "user", ask, ago(40, 30),
                     {"driver": "claudeAgent", "nativeId": f"{DOCKER[:8]}-u1"})
        self.t3_says("docker", 2, "assistant", fixed, ago(40, 5),
                     {"driver": "claudeAgent", "nativeId": f"msg_{DOCKER[:8]}_2:text:0"})
        brief = "Check the Docker daemon log for driver errors."
        report = "The log says overlay2 is missing."
        self.thread("docker-delegate", "homelab", "Read the daemon log", "codex", DELEGATE, old,
                    parent="docker")
        self.codex_log(DELEGATE, "/work/homelab",
                       [("user", brief, ago(40, 20)), ("assistant", report, ago(40, 10))],
                       "vscode")
        self.t3_says("docker-delegate", 1, "user", brief, ago(40, 20),
                     {"driver": "codex", "nativeId": f"{DELEGATE[-4:]}-1"}, by="agent")
        self.t3_says("docker-delegate", 2, "assistant", report, ago(40, 10),
                     {"driver": "codex", "nativeId": f"{DELEGATE[-4:]}-2"})

        brief, report = "Write down what the Docker fix was.", "I wrote it down in docker.md."
        self.thread("docker-notes", "homelab", "Note the fix", "opencode", "ses_docker", old,
                    parent="docker")
        self.session("ses_docker", "Note the fix", "/work/homelab",
                     [("user", brief, ago(40, 4)), ("assistant", report, ago(40, 3))])
        self.t3_says("docker-notes", 1, "user", brief, ago(40, 4),
                     {"driver": "opencode", "nativeId": "msg_ses_docker_1"}, by="agent")
        self.t3_says("docker-notes", 2, "assistant", report, ago(40, 3),
                     {"driver": "opencode", "nativeId": "msg_ses_docker_2"})

        ask = "Which wallpaper app also changes the lock screen?"
        self.thread("wallpaper", "desk", "Pick a wallpaper app", "claudeAgent", WALLPAPER)
        self.claude(WALLPAPER, "/work/desk", [("user", ask, ago(1))])
        self.t3_says("wallpaper", 1, "user", ask, ago(1),
                     {"driver": "claudeAgent", "nativeId": f"{WALLPAPER[:8]}-u1"})

        self.claude(
            LOCK, "/work/desk",
            [
                ("user", f"Make the lock screen show the time. The login is password={PASSWORD}",
                 ago(40, 60)),
                ("assistant",
                 [{"type": "thinking", "thinking": THINKING},
                  {"type": "tool_use", "id": "toolu_1", "name": "Bash",
                   "input": {"command": "cat lockscreen.conf"}}], ago(40, 59)),
                ("user", [{"type": "tool_result", "tool_use_id": "toolu_1",
                           "content": TOOL_OUTPUT}], ago(40, 58)),
                ("assistant", [{"type": "text", "text": "The lock screen shows the time now."}],
                 ago(40, 57)),
            ],
            title="Lock screen clock",
        )
        self.claude_app(LOCK, archived=old)

        self.claude(RECENT, "/work/desk", [("user", "Dim the monitor at night", ago(2, 10))],
                    title="Night dimming")
        self.claude_app(RECENT, archived=recent)

        self.claude(TERMINAL, "/work/notes", [("user", "Rename my notes by date", ago(30))])

        root = self.codex_log(EXEC, "/work/homelab",
                              [("user", "List the open ports", ago(40, 40)),
                               ("assistant", PORTS_REPLY, ago(40, 39))], "exec")
        if forks:
            self.codex_forks(root, forks == "edited")

        self.session("ses_notes", "Sort the notes", "/work/notes",
                     [("user", "Sort my notes into folders", ago(20)),
                      ("assistant", "I sorted them into three folders.", ago(20, -1))])
        undo = self.home / ".local/share/opencode/snapshot/no-session-left"
        undo.mkdir(parents=True)
        (undo / "undo").write_text("x" * 1000)


class FakeT3(socketserver.ThreadingTCPServer):
    daemon_threads = True

    def __init__(self, home):
        super().__init__(("127.0.0.1", 0), Client)
        self.home, self.commands = home, []
        self.runtime = home / ".t3/userdata/server-runtime.json"

    def __enter__(self):
        threading.Thread(target=self.serve_forever, daemon=True).start()
        host, port = self.server_address
        self.runtime.write_text(json.dumps({"origin": f"http://{host}:{port}"}))
        return self

    def __exit__(self, *_):
        self.runtime.unlink(missing_ok=True)
        self.shutdown()
        self.server_close()


class Client(socketserver.StreamRequestHandler):
    def send(self, text):
        data = text.encode()
        self.wfile.write(b"\x81\x7e" + struct.pack(">H", len(data)) + data)

    def handle(self):
        head = []
        while line := self.rfile.readline().decode().strip():
            head.append(line)
        if f"Authorization: Bearer {TOKEN}" not in head:
            self.wfile.write(b"HTTP/1.1 401 Unauthorized\r\n\r\n")
            return
        self.wfile.write(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n")
        length = self.rfile.read(2)[1] & 0x7F
        if length == 126:
            [length] = struct.unpack(">H", self.rfile.read(2))
        mask = self.rfile.read(4)
        text = bytes(b ^ mask[n % 4] for n, b in enumerate(self.rfile.read(length)))
        command = json.loads(text)["payload"]
        self.server.commands.append(command)
        timeline = self.server.home.parent / "calls.log"
        if timeline.is_file():
            with timeline.open("a") as log:
                print("t3 received", command["type"], command["threadId"], file=log)
        with sqlite3.connect(self.server.home / T3_DB, timeout=30) as db:
            db.execute(
                """WITH RECURSIVE gone(id) AS (SELECT :thread UNION
                     SELECT thread_id FROM orchestration_v2_projection_threads
                     WHERE deleted_at IS NULL AND json_type(payload_json, '$.lineage.sideChat') = 'true'
                       AND thread_id IN (SELECT target_thread_id
                         FROM orchestration_v2_projection_context_transfers
                         WHERE source_thread_id = :thread AND type = 'fork')
                     UNION
                     SELECT thread_id FROM orchestration_v2_projection_threads, gone
                     WHERE deleted_at IS NULL AND json_extract(payload_json, '$.lineage.parentThreadId') = gone.id
                       AND (json_extract(payload_json, '$.lineage.relationshipToParent') = 'subagent'
                            OR json_extract(payload_json, '$.lineage.sideChat') = 1))
                   UPDATE orchestration_v2_projection_threads SET deleted_at = :deleted
                   WHERE deleted_at IS NULL AND thread_id IN gone""",
                {"thread": command["threadId"], "deleted": iso(datetime.now(timezone.utc))},
            )
        done = {"_tag": "Success", "value": {"sequence": 1}}
        self.send(json.dumps({"_tag": "Exit", "requestId": "1", "exit": done}))


if __name__ == "__main__":
    import subprocess
    import sys
    from pathlib import Path

    home = Path.home()
    if not (home.parent / "run.json").is_file() or home.name != "home":
        sys.exit("start the stand-in through control-yapstash run --t3")
    with FakeT3(home) as server:
        result = subprocess.run(sys.argv[1:])
    with open(home.parent / "t3.log", "w") as log:
        for command in server.commands:
            print(command["type"], command["threadId"], file=log)
    sys.exit(result.returncode)
