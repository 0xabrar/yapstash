import hashlib
import json
import os
import re
import shlex
import shutil
import sqlite3
import subprocess
import sys
import threading
from concurrent.futures import ProcessPoolExecutor
from contextlib import closing
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "verify-yapstash"))
from world import CODEX_DB, OPENCODE_DB, T3_DB, TOKEN, FakeT3, World, ago, iso, ms  # noqa: E402

WORK = Path(sys.argv[1])
LATE = "Written while logtrim was deleting"
AGAIN = "Written after logtrim was stopped"
AFTER_WAIT = iso(ago(-30))
CLAUDE = "c1a00000-0000-4000-8000-000000000001"
CODEX = "01a00000-0000-7000-8000-000000000001"
CHILD = "01a00000-0000-7000-8000-000000000002"
LOG = f".claude/projects/-work-homelab/{CLAUDE}.jsonl"
CODEX_LOG = f".codex/sessions/rollout-*-{CODEX}.jsonl"
COPY = f".claude/projects/-work-elsewhere/{CLAUDE}.jsonl"
AGENTS = f".claude/projects/-work-homelab/{CLAUDE}/subagents"
SAID = [("user", "Question about Docker", ago(10, 9)),
        ("assistant", [{"type": "text", "text": "Answer about Docker"}], ago(10, 8))]


STUBS = {
    "t3": f"#!/bin/sh\necho {TOKEN}\n",
    "codex": """#!/usr/bin/python3 -IS
import os, pathlib, sqlite3, sys
home = pathlib.Path(os.environ["HOME"])
if sys.argv[1] == "delete":
    with sqlite3.connect(home / ".codex/state_5.sqlite") as db:
        ids = [sys.argv[-1]]
        for id in ids:
            ids += [c for c, in db.execute(
                "SELECT child_thread_id FROM thread_spawn_edges WHERE parent_thread_id = ?", [id])]
        for id in ids:
            for log in (home / ".codex").rglob(f"rollout-*-{id}.jsonl"):
                log.unlink()
            db.execute("DELETE FROM threads WHERE id = ?", [id])
""",
    "opencode": """#!/usr/bin/python3 -IS
import os, pathlib, sqlite3, sys
with sqlite3.connect(pathlib.Path(os.environ["HOME"], ".local/share/opencode/opencode.db")) as db:
    for table, key in [("session_message", "session_id"), ("session_part", "session_id"), ("session_v2", "id")]:
        db.execute(f"DELETE FROM {table} WHERE {key} = ?", sys.argv[3:])
""",
}


WRITTEN = '; : > "$PAUSE_HOME"/written'


def claude_line(text, id="late", after=f"{CLAUDE[:8]}-u2"):
    return json.dumps({"type": "user", "uuid": id, "parentUuid": after,
                       "sessionId": CLAUDE, "cwd": "/work/homelab", "timestamp": iso(ago(0)),
                       "message": {"role": "user", "content": text}})


def codex_line(text, id="late", at=9):
    content = [{"type": "input_text", "text": text}]
    return json.dumps({"type": "response_item", "timestamp": iso(ago(0)), "ordinal": at, "payload":
                       {"type": "message", "role": "user", "id": id, "content": content}})


def add(path, line):
    path = f'"$PAUSE_HOME"/home/{path}'
    return f"for f in {path}; do [ ! -e $f ] || {{ printf '%s\\n' {shlex.quote(line)} >> $f{WRITTEN}; }}; done"


def sql(database, *statements):
    return " ".join(shlex.quote(w) for w in ["/usr/bin/python3", "-ISc", """
import os, sqlite3, sys
try:
    with sqlite3.connect(os.environ["PAUSE_HOME"] + "/home/" + sys.argv[1], timeout=0) as db:
        written = all([db.execute(statement).rowcount for statement in sys.argv[2:]])
    if written: open(os.environ["PAUSE_HOME"] + "/written", "w")
except sqlite3.OperationalError as e:
    if e.sqlite_errorcode not in (sqlite3.SQLITE_BUSY, sqlite3.SQLITE_LOCKED): raise
""", database, *statements])


def t3_says(text, id="late", at=9):
    return sql(
        T3_DB,
        f"""INSERT INTO orchestration_v2_projection_messages SELECT '{id}', thread_id, 'user',
            '{iso(ago(0))}', '{iso(ago(0))}', '{{"text": "{text}", "createdBy": "user"}}', NULL
            FROM orchestration_v2_projection_threads WHERE thread_id = 'docker' AND deleted_at IS NULL""",
        f"""INSERT INTO orchestration_v2_projection_turn_items SELECT '{id}', thread_id, 'pt-docker', {at},
            'user_message', 'completed', '{iso(ago(0))}', '{{"messageId": "{id}"}}', NULL
            FROM orchestration_v2_projection_threads WHERE thread_id = 'docker' AND deleted_at IS NULL""")


def opencode_says(text, id="late", at=9):
    return sql(
        OPENCODE_DB,
        f"""INSERT INTO session_message SELECT '{id}', id, 'user', {at}, {ms(ago(0))}, {ms(ago(0))},
            '{{"text": "{text}"}}' FROM session_v2 WHERE id = 'ses_docker'""")


NEW_AGENT = (f'd="$PAUSE_HOME"/home/{AGENTS}; [ ! -d "$d" ] || {{ '
             f"printf '%s\\n' {shlex.quote(claude_line(LATE))} > \"$d\"/agent-new.jsonl{WRITTEN}; }}")
CHILD_META = json.dumps({"type": "session_meta", "timestamp": iso(ago(0)), "ordinal": 0,
                         "payload": {"id": CHILD, "cwd": "/work", "source": "vscode"}})
NEW_CHILD = (f'for f in "$PAUSE_HOME"/home/.codex/sessions/rollout-*-{CODEX}.jsonl; do [ ! -e $f ] || {{ '
             + sql(CODEX_DB, f"INSERT INTO thread_spawn_edges VALUES ('{CODEX}', '{CHILD}', 'open')")
             + f"; printf '%s\\n' {shlex.quote(CHILD_META)} {shlex.quote(codex_line(LATE))}"
             + f' > "$PAUSE_HOME"/home/.codex/sessions/rollout-2026-12-20T10-00-00-{CHILD}.jsonl; }}; done')


def claude(world):
    world.claude(CLAUDE, "/work/homelab", SAID)
    world.claude_app(CLAUDE, archived=ago(10))
    agent = json.loads(claude_line("Report about Docker")) | {"timestamp": iso(ago(10, 8))}
    path = world.home / AGENTS / "agent-a1.jsonl"
    path.parent.mkdir(parents=True)
    path.write_text(json.dumps(agent) + "\n")


def claude_twice(world):
    claude(world)
    (world.home / COPY).parent.mkdir()
    shutil.copy(world.home / LOG, world.home / COPY)


def codex(world):
    world.codex.execute("CREATE TABLE thread_spawn_edges (parent_thread_id TEXT, "
                        "child_thread_id TEXT PRIMARY KEY, status TEXT)")
    said = [(role, "Question about ports" if role == "user" else "Answer about ports", when)
            for role, _, when in SAID]
    _, path, _ = world.codex_log(CODEX, "/work/homelab", said, "exec")
    path = path.rename(world.home / ".codex/sessions" / path.name)
    world.codex.execute("UPDATE threads SET rollout_path = ? WHERE id = ?", (str(path), CODEX))


def t3(world, driver, log):
    world.thread("docker", "homelab", "Docker", driver, log, settled=ago(10))
    for n, (role, text, when) in enumerate(SAID, 1):
        text = text if role == "user" else text[0]["text"]
        world.t3_says("docker", n, role, text, when)
    if driver == "claudeAgent":
        world.t3_says("docker", 4, "assistant", "Report about Docker", ago(10, 6))
    elif driver == "codex":
        world.t3_says("docker", 4, "user", "Question about ports", ago(10, 6))
        world.t3_says("docker", 5, "assistant", "Answer about ports", ago(10, 5))


def t3_claude(world):
    claude(world)
    t3(world, "claudeAgent", CLAUDE)


def t3_claude_twice(world):
    claude_twice(world)
    t3(world, "claudeAgent", CLAUDE)


def t3_codex(world):
    codex(world)
    t3(world, "codex", CODEX)


def t3_child(world):
    t3_codex(world)
    world.t3_says("docker", 6, "assistant", "Child checked ports", ago(10, 4))
    _, path, _ = world.codex_log(CHILD, "/work/homelab", [("assistant", "Child checked ports", ago(10))], "exec")
    lines = path.read_text().splitlines()
    meta = json.loads(lines[0])
    meta["payload"]["parent_thread_id"] = CODEX
    path.write_text("\n".join([json.dumps(meta), *lines[1:]]) + "\n")


def t3_opencode(world):
    world.opencode.execute("DROP TABLE session")
    world.session("ses_docker", "Docker", "/work/homelab",
                  [("user", "Question about Docker", ago(10, 9)),
                   ("assistant", "Answer about Docker", ago(10, 8))])
    t3(world, "opencode", "ses_docker")


RETRIES = {claude: t3_claude, claude_twice: t3_claude_twice, codex: t3_codex}
CHATS = {f.__name__: f for f in [*RETRIES, *RETRIES.values(), t3_child, t3_opencode]}


def cleanup_start(trace):
    opened = f"open /home/{T3_DB}"
    return trace.index(opened, trace.index(opened) + 1) + 1


T3_COPY = "a message in the second copy of that log"
WRITES = {
    "a message in a Claude log": (claude, add(LOG, claude_line(LATE)), 18),
    "a message in the log of a Claude agent":
        (claude, add(f"{AGENTS}/agent-a1.jsonl", claude_line(LATE)), 23),
    "a new Claude agent": (claude, NEW_AGENT, 78),
    "a message in the second copy of a Claude log":
        (claude_twice, add(COPY, claude_line(LATE)), 73),
    "a message in a Codex log": (codex, add(CODEX_LOG, codex_line(LATE)), 19),
    "a new chat that Codex spawned": (codex, NEW_CHILD, 80),
    "a message in a T3 Code thread": (t3_claude, t3_says(LATE), 6),
    "a message in the Claude log of a T3 Code thread": (t3_claude, add(LOG, claude_line(LATE)), 18),
    T3_COPY: (t3_claude_twice, add(COPY, claude_line(LATE)), 110),
    "a message in the OpenCode session of a T3 Code thread": (t3_opencode, opencode_says(LATE), 2),
}


GOES_ON = {
    claude: [add(LOG, claude_line(LATE)), add(LOG, claude_line(AGAIN, "again", "late"))],
    codex: [add(CODEX_LOG, codex_line(LATE)), add(CODEX_LOG, codex_line(AGAIN, "again", 10))],
    t3_codex: [add(CODEX_LOG, codex_line(LATE)), add(CODEX_LOG, codex_line(AGAIN, "again", 10))],
    t3_child: [add(CODEX_LOG, codex_line(LATE)), add(CODEX_LOG, codex_line(AGAIN, "again", 10))],
    t3_claude: [add(LOG, claude_line(LATE)), t3_says(AGAIN, "again", 10)],
    t3_opencode: [opencode_says(LATE), opencode_says(AGAIN, "again", 10)],
}


class InterruptibleT3(FakeT3):
    def handle_error(self, *_):
        if not isinstance(sys.exc_info()[1], (IndexError, ConnectionError)):
            super().handle_error(*_)


class Home:
    server = None

    def __init__(self, chats, name, *, empty_archive=False):
        self.dir = WORK / "runs" / name
        ignore = shutil.ignore_patterns("chats.db*") if empty_archive else None
        shutil.copytree(WORK / "seeds" / chats, self.dir, ignore=ignore)
        self.home = self.dir / "home"
        self.db = self.dir / "chats.db"
        with closing(sqlite3.connect(self.home / CODEX_DB)) as db, db:
            for path in (self.home / ".codex").rglob("rollout-*.jsonl"):
                db.execute("UPDATE threads SET rollout_path = ? WHERE id = ?", (str(path), path.stem[-36:]))
        if not Home.server:
            Home.server = InterruptibleT3(self.home)
            threading.Thread(target=Home.server.serve_forever, daemon=True).start()
        Home.server.home = self.home
        host, port = Home.server.server_address
        (self.home / ".t3/userdata/server-runtime.json").write_text(
            json.dumps({"origin": f"http://{host}:{port}"}))

    def __enter__(self):
        return self

    def __exit__(self, *_):
        shutil.rmtree(self.dir)

    def logtrim(self, *args, retry=False, conflict=False, damaged=False, **pause):
        env = {"PATH": "/usr/bin:/bin", "HOME": str(self.home), "PAUSE_HOME": str(self.dir),
               **{f"LOGTRIM_{n.upper()}": str(WORK / "stubs" / f"fake-{n}") for n in STUBS}}
        if pause:
            env |= {"LD_PRELOAD": str(WORK / "pause.so"), "PAUSE_TRACE": str(self.dir / "trace")}
            env |= {f"PAUSE_{k.upper()}": str(v) for k, v in pause.items()}
        out = subprocess.run([WORK / "logtrim", "sync", "--home", self.home, "--db", self.db, *args],
                             env=env, capture_output=True, text=True)
        if damaged:
            if out.returncode == 1 and re.fullmatch(
                rf"Not deleted: chat [0-9]+: claude:{CLAUDE} has a damaged line", out.stderr.strip()
            ):
                return out
            raise SystemExit(f"BREAK {self.dir.name}: expected a damaged log\n{out.stdout}{out.stderr}")
        if conflict:
            if out.returncode == 1 and re.fullmatch(
                rf"Not saved: claude:{CLAUDE}: log history disagrees with the saved bytes\. "
                rf"The previous checkpoint stays\nNot deleted: chat \d+: claude:{CLAUDE}: "
                rf"log history disagrees with the saved bytes", out.stderr.strip()
            ):
                return out
            raise SystemExit(f"BREAK {self.dir.name}: expected a history conflict\n{out.stdout}{out.stderr}")
        if out.returncode == 1 and re.fullmatch(
            rf"Note: Claude Code .*What it doesn't know: assistant_v2\.\n"
            rf"Not saved: claude:{CLAUDE}: provider changed without a readable T3 owner\. "
            r"The previous checkpoint stays", out.stderr.strip()
        ) and "Only in T3" not in self.originals() and LATE in self.originals():
            return out
        if out.returncode == 1 and re.fullmatch(
            rf"Note: claude: 1 originals are missing together with the folder they were in, "
            rf"so they were not marked as gone\.\nNot saved: claude:{CLAUDE}: "
            r"provider changed without a readable T3 owner\. The previous checkpoint stays",
            out.stderr.strip()
        ) and AGAIN in self.originals() and "Only in T3" not in self.originals():
            return out
        if out.returncode == 1 and re.fullmatch(
            r"(?:Not saved: [\w:@-]+: provider changed without a readable T3 owner\. "
            r"The previous checkpoint stays\n)+Not deleted: chat \d+: [\w:@-]+ changed since the last save",
            out.stderr.strip()
        ) and "Only in T3" not in self.originals() and (LATE in self.originals() or AGAIN in self.originals()):
            return out
        if out.returncode == 0 or (out.returncode == -9 and pause.get("do") == "kill"):
            return out
        if out.returncode == 1 and retry and re.fullmatch(
            r"(?:Not saved: opencode: )?cannot read .*/(?:opencode/opencode|sqlite/codex)\.db: "
            r"attempt to write a readonly database: Error code 776: Database has hot journal "
            r"that must be rolled back \(requires write access\)", out.stderr.strip()
        ):
            print(f"  RETRY    {self.dir.name}: {out.stderr.strip()}", flush=True)
            return out
        if out.returncode == 1 and pause.get("do") not in (None, "kill") and re.fullmatch(
            rf"(?:Not saved: claude:{CLAUDE}: conflicting logs for the same session\. Both files stay\n)?"
            r"Not deleted: chat \d+: (?:the saved copy differs at its end|"
            r"[\w:@-]+ changed since the last save|"
            r"claude:[\w-]+ has two logs that aren't the same|"
            r"cannot delete claude:[\w-]+: Directory not empty \(os error 39\))", out.stderr.strip()
        ) and (self.dir / "written").exists() and LATE in self.originals():
            return out
        raise SystemExit(f"{self.dir.name}: logtrim failed: {out.returncode}\n{out.stdout}{out.stderr}")

    def write(self, change, text):
        (self.dir / "written").unlink(missing_ok=True)
        subprocess.run(["sh", "-c", change], env={"PATH": "/usr/bin:/bin", "PAUSE_HOME": str(self.dir)},
                       check=True)
        return [text] if (self.dir / "written").exists() else []

    def finish(self, known):
        out = self.logtrim("--delete", "--now", iso(ago(-60)), retry=True)
        there = self.originals()
        left = [m for m in known if m in there]
        if left or (out.returncode and there):
            raise SystemExit(f"{self.dir.name}: the next run left {left}\n{out.stdout}{out.stderr}")
        return self.lost(known)

    def trace(self):
        steps = (self.dir / "trace").read_text().splitlines()
        return [line.split(" ", 1)[1] for line in steps]

    def originals(self):
        text = "".join(p.read_text() for p in self.home.rglob("*.jsonl"))
        with closing(sqlite3.connect(self.home / T3_DB)) as db:
            text += "".join(r for r, in db.execute(
                "SELECT m.payload_json FROM orchestration_v2_projection_messages m JOIN "
                "orchestration_v2_projection_threads t USING (thread_id) WHERE t.deleted_at IS NULL"))
        with closing(sqlite3.connect(self.home / OPENCODE_DB)) as db:
            text += "".join(r for r, in db.execute(
                "SELECT data FROM session_message UNION ALL SELECT data FROM session_part"))
        return text

    def lost(self, messages):
        there = self.originals()
        if "Only in T3" in there:
            return [m for m in messages if m not in there]
        saved = self.read_texts()
        return [m for m in messages if m not in saved and m not in there]

    def read_texts(self, *options):
        out = subprocess.run([WORK / "yapstash", "read", "--home", self.home, "--db", self.db,
                              "--json", *options, "t3:docker"], capture_output=True, text=True)
        if out.returncode or not json.loads(out.stdout)["results"]:
            raise SystemExit(f"yapstash could not read the saved chats: {out.stdout}{out.stderr}")
        return {row["text"] for row in json.loads(out.stdout)["results"]}


def messages(chats):
    expected = ["Question about Docker", "Answer about Docker", "Only in T3"]
    owner = RETRIES.get(CHATS[chats], CHATS[chats])
    if owner in (t3_claude, t3_claude_twice):
        expected.append("Report about Docker")
    if owner in (t3_codex, t3_child):
        expected.extend(["Question about ports", "Answer about ports"])
    if owner == t3_child:
        expected.append("Child checked ports")
    return expected


def after_t3(trace):
    return max(i for i, line in enumerate(trace, 1) if line.startswith("send to T3 Code")) + 1


def first_save():
    known = messages("t3_claude")
    with Home("t3_claude", "first", empty_archive=True) as home:
        home.logtrim("--delete", at=0, wal=1)
        trace = home.trace()
        if home.originals() or home.lost(known):
            raise SystemExit("first save did not archive and delete all messages")
    partial = False
    for step, call in enumerate(trace[:cleanup_start(trace)], 1):
        if call != "sync /chats.db-wal":
            continue
        with Home("t3_claude", f"first-{step}", empty_archive=True) as home:
            if home.logtrim("--delete", at=step, do="kill", wal=1).returncode != -9:
                raise SystemExit(f"missed first save interruption at {step}")
            # Let SQLite recover a copy so LogTrim still has to recover the original.
            snapshot = home.dir / "snapshot"
            snapshot.mkdir()
            for path in home.dir.glob("chats.db*"):
                shutil.copy(path, snapshot / path.name)
            with closing(sqlite3.connect(snapshot / home.db.name)) as db:
                if db.execute("SELECT 1 FROM sqlite_schema WHERE name='sources'").fetchone():
                    count, = db.execute("SELECT count(*) FROM sources").fetchone()
                    partial |= 0 < count < 3
            if not home.write(t3_says(AGAIN), AGAIN) or home.finish([*known, AGAIN]):
                raise SystemExit(f"first save lost a message at {step}")
    if not partial:
        raise SystemExit("no stop between commits of the T3 conversation and its agent")
    print("  ok       first save interrupted between conversation commits, then appended and retried")


def unreadable(trace):
    line = json.dumps({"type": "assistant_v2", "message": {"content": LATE}})
    for step, path in [(1, LOG), (after_t3(trace), LOG), (1, COPY)]:
        chats = "t3_claude_twice" if path == COPY else "t3_claude"
        with Home(chats, f"unknown-{chats}-{step}") as home:
            if path == COPY:
                with (home.home / LOG).open("a") as log:
                    print(json.dumps({"type": "progress", "data": "x" * len(line)}), file=log)
            home.logtrim("--delete", at=step, do=add(path, line))
            there = home.originals()
            if LATE not in there or ("Only in T3" in there) != (step == 1):
                raise SystemExit(f"unknown words did not stop deletion at step {step}")
            home.logtrim("--delete", "--now", AFTER_WAIT)
            if home.originals() != there or home.lost(messages(chats)):
                raise SystemExit("retry lost words or deleted an unreadable log")
    print("  ok       unreadable records in either copy held the family, and the later one held the log")


def interrupted_request(with_lists=False):
    text = "The violet balloon belongs in the archive"
    result = {"type": "tool_result", "tool_use_id": "toolu_fake", "content": "z" * 70000}
    if with_lists:
        result["content"] = [{"type": "text", "text": result["content"]}]
    message = {"role": "user", "content": [result, {"type": "text", "text": text}]}
    canonical = json.dumps(message, sort_keys=True, separators=(",", ":")).encode()
    blob = {"type": "api-request-blob", "sessionId": CLAUDE,
            "hash": hashlib.sha256(canonical).hexdigest(), "message": message}
    request = json.dumps(blob, separators=(",", ":"))
    def text_blob(words):
        msg = {"role": "user", "content": [{"type": "text", "text": words}]}
        data = json.dumps(msg, sort_keys=True, separators=(",", ":")).encode()
        return json.dumps({"type": "api-request-blob", "sessionId": CLAUDE,
                           "hash": hashlib.sha256(data).hexdigest(), "message": msg})

    rows = [claude_line([result], "tool"), claude_line(text, "words", "tool"),
            text_blob(text), request[:66000], json.dumps({"type": "progress"}), request,
            json.dumps({"type": "frame-link", "sessionId": CLAUDE,
                        "timestamp": iso(ago(0)), "artifactCount": 1})]
    known = [*messages("t3_claude"), text]
    if with_lists:
        cut = '{"type":"user","message":{"role":"user","content":"unfinished'
        rows.insert(0, cut + json.dumps({"type": "api-request-route", "sessionId": CLAUDE}))
        recap = "We picked a violet balloon for the picnic."
        summary = json.loads(claude_line(recap, "recap", "words"))
        summary["isCompactSummary"] = True
        compact = json.loads(text_blob(text))
        compact["message"]["content"] = text
        link = {"type": "api-request", "sessionId": CLAUDE, "id": "request",
                "requestDigest": "digest", "shapeHash": "shape", "tail": [compact["hash"]]}
        rows.extend([json.dumps(summary), text_blob(text), json.dumps(compact), json.dumps(link)])
        reply = {"role": "assistant", "content": [{"type": "text", "text": "Only in a request"}]}
        orphan = {"type": "api-request-blob", "sessionId": CLAUDE,
                  "hash": "a1" * 32, "message": reply}
        with Home("t3_claude", "foreign-request") as home:
            log = home.home / LOG
            with log.open("a") as file:
                print(json.dumps(dict(orphan, sessionId="another-session")), file=file)
            before = log.read_bytes()
            home.logtrim("--delete", "--now", AFTER_WAIT)
            if "Only in T3" not in home.originals() or log.read_bytes() != before:
                raise SystemExit("a request from a different session did not hold the family")
        with Home("t3_claude", "ambiguous-retry") as home:
            log = home.home / LOG
            with log.open("a") as file:
                print(*rows, request, sep="\n", file=file)
            before = log.read_bytes()
            home.logtrim("--delete", "--now", AFTER_WAIT, damaged=True)
            if "Only in T3" not in home.originals() or log.read_bytes() != before:
                raise SystemExit("a second complete retry did not hold the family")
        rows.append(json.dumps(orphan))
    step = 0
    for name in ["complete", "interrupted", "changed"]:
        with Home("t3_claude", f"repeat-{name}-{with_lists}") as home:
            log = home.home / LOG
            with log.open("a") as file:
                print(*rows, sep="\n", file=file)
            if not home.write(t3_says(text, "balloon", 5), text):
                raise SystemExit("missing T3 user message")
            if with_lists:
                if not home.write(t3_says(recap, "summary", 6), recap):
                    raise SystemExit("missing T3 recap")
                with closing(sqlite3.connect(home.home / T3_DB)) as db, db:
                    db.execute("UPDATE orchestration_v2_projection_messages "
                               "SET payload_json=json_set(payload_json, '$.notification', json('{}')) "
                               "WHERE message_id='summary'")
            out = home.logtrim("--delete", "--now", AFTER_WAIT, at=step, do="kill")
            if not step:
                if out.returncode or home.originals() or home.lost(known):
                    raise SystemExit("verified request did not clean up with its messages saved")
                step = after_t3(home.trace())
            else:
                if out.returncode != -9 or "Only in T3" in home.originals() or not log.exists():
                    raise SystemExit("missed the stop between T3 and verified request deletion")
                if name == "changed":
                    extra = json.dumps({"type": "assistant_v2", "message": {"content": LATE}})
                    with log.open("a") as file:
                        print(extra, file=file)
                    before = log.read_bytes()
                    home.logtrim("--delete", "--now", iso(ago(-60)))
                    if not log.exists() or log.read_bytes() != before or home.lost(known):
                        raise SystemExit("verified request retry ignored a new unreadable message")
                elif home.finish(known) or log.exists():
                    raise SystemExit("verified request retry lost a message or kept the log")
            if with_lists and "Only in a request" in home.read_texts():
                raise SystemExit("outbound context became an ordinary assistant reply")
            if with_lists and recap not in home.read_texts("--who", "injected"):
                raise SystemExit("the saved T3 recap is missing from the archive")
    print("  ok       verified Claude repeat survived interruption immediately after T3 deletion")


def interrupted_copies(chats):
    original = "Extra message in the longer Claude log"
    known = [*messages(chats), original]

    def prepare(home, interrupt):
        projects = home.home / ".claude/projects"
        first, second = [str((p / f"{CLAUDE}.jsonl").relative_to(home.home))
                         for p in projects.iterdir() if (p / f"{CLAUDE}.jsonl").is_file()]
        if {first, second} != {LOG, COPY} or not home.write(add(first, claude_line(original, "longer")), original):
            raise SystemExit("missing longer log")
        if not home.write(t3_says(original, "longer", 5), original):
            raise SystemExit("missing T3 counterpart of longer log")
        if interrupt:
            step = after_t3(longer_trace)
            result = home.logtrim("--delete", "--now", AFTER_WAIT, at=step, do="kill")
            if result.returncode != -9 or "Only in T3" in home.originals():
                raise SystemExit("missed T3 interruption with longer log")
            (home.dir / "trace").write_text("")
        return first, second

    owner = "t3_claude_twice"
    if chats == "claude_twice":
        with Home(owner, "longer-trace") as home:
            prepare(home, False)
            home.logtrim("--delete", "--now", AFTER_WAIT, at=0)
            longer_trace = home.trace()
    with Home(owner, "longer-" + chats) as home:
        prepare(home, chats == "claude_twice")
        home.logtrim("--delete", "--now", AFTER_WAIT, at=0)
        if home.originals() or home.lost(known):
            raise SystemExit("undisturbed cleanup of unequal logs failed")
    with Home(owner, "between-" + chats) as home:
        first, second = prepare(home, chats == "claude_twice")
        out = home.logtrim("--delete", "--now", AFTER_WAIT, remove=home.home / second, do="kill")
        trace = home.trace()
        step = len(trace)
        if (out.returncode != -9 or not trace or trace[-1] != "remove /home/" + second
                or (home.home / first).exists() or not (home.home / second).exists() or home.lost(known)):
            raise SystemExit(f"{chats}: expected only the saved shorter copy at stop, got {trace[-3:]}")
        if not home.write(add(second, claude_line(AGAIN, "shorter")), AGAIN):
            raise SystemExit("could not append to surviving log")
        for _ in range(2):
            home.logtrim("--delete", "--now", iso(ago(-60)), conflict=True)
            if AGAIN not in (home.home / second).read_text():
                raise SystemExit("BREAK the surviving log lost its new message")
            saved = home.read_texts()
            if AGAIN in saved:
                raise SystemExit("BREAK the conflicting provider message appeared in T3 history")
            lost = [m for m in known if m not in saved]
            if lost:
                break
        print(f"  {'BREAK' if lost else 'ok   '}    {chats}: stopped before removing the second log at "
              f"{step}, appended and retried. Missing from originals and yapstash read: {lost}")
        return bool(lost)


def seed(chats):
    fixture = CHATS[chats]
    if fixture in RETRIES:
        standalone = "standalone-" + chats
        create(standalone, fixture)
        with Home(standalone, standalone) as home:
            original = home.originals()
            home.logtrim("--delete", "--now", AFTER_WAIT)
            if not original or home.originals() != original:
                raise SystemExit(f"{chats}: standalone originals changed")
        owner = RETRIES[fixture].__name__
        _, trace = baseline(owner)
        step = after_t3(trace)
        with Home(owner, "interrupt-" + chats) as home:
            result = home.logtrim("--delete", at=step, do="kill")
            if result.returncode != -9 or "Only in T3" in home.originals() or not home.originals():
                raise SystemExit(f"{chats}: did not stop after T3 deletion")
            with closing(sqlite3.connect(home.db)) as db:
                checked, gone = db.execute("SELECT checked_at, gone_at FROM sources WHERE store='t3'").fetchone()
                if checked is None or gone is not None:
                    raise SystemExit(f"{chats}: expected a checked thread before mark_gone")
            (home.dir / "trace").write_text("")
            shutil.copytree(home.dir, WORK / "seeds" / chats)
        if fixture in GOES_ON:
            _, trace = baseline(owner, stop=True)
            with Home(owner, "interrupt-stop-" + chats) as home:
                before_stop(home, owner)
                result = home.logtrim("--delete", "--now", AFTER_WAIT, at=after_t3(trace), do="kill", wal=1)
                if result.returncode != -9 or "Only in T3" in home.originals() or LATE not in home.originals():
                    raise SystemExit(f"{chats}: missing provider write at T3 interruption")
                (home.dir / "trace").write_text("")
                shutil.copytree(home.dir, WORK / "seeds" / ("stop-" + chats))
        print(f"  ok       {chats}: retained standalone, interrupted owned cleanup after T3 deletion")
    else:
        create(chats, fixture)


def create(chats, fixture):
    dir = WORK / "seeds" / chats
    home = dir / "home"
    home.mkdir(parents=True)
    world = World(home)
    world.tables()
    fixture(world)
    if fixture not in RETRIES:
        world.t3_says("docker", 3, "assistant", "Only in T3", ago(10, 7))
    for db in [world.t3, world.codex, world.opencode]:
        db.close()
    (dir / "trace").write_text("")
    subprocess.run([WORK / "logtrim", "sync", "--home", home, "--db", dir / "chats.db"], check=True,
                   env={"HOME": str(home)}, capture_output=True)


def before_stop(home, chats):
    if not home.write(t3_says(LATE), LATE):
        raise SystemExit(f"{chats}: missing T3 write before stop")
    if not home.write(GOES_ON[CHATS[chats]][0], LATE):
        raise SystemExit(f"{chats}: missing provider write before stop")


def baseline(chats, stop=False):
    known = messages(chats)
    seed = "stop-" + chats if stop and CHATS[chats] in RETRIES else chats
    with Home(seed, f"plain-{chats}-{stop}") as home:
        if stop:
            known = [*known, LATE]
            if seed == chats:
                before_stop(home, chats)
        home.logtrim("--delete", *(["--now", AFTER_WAIT] if stop else []), at=0, wal=int(stop))
        trace = home.trace()
        if stop and "write /chats.db-wal" not in trace[:cleanup_start(trace)]:
            raise SystemExit(f"{chats}: no archive writes during save")
        if chats == "t3_child":
            deletes = [line.split()[-1] for line in trace if line.startswith("start fake-codex delete")]
            if deletes != [CHILD, CODEX]:
                raise SystemExit(f"expected child before parent, got {deletes}")
        there = home.originals()
        left = [m for m in known if m in there]
        lost = home.lost(known)
        if left or lost or not trace:
            raise SystemExit(f"{chats}: an undisturbed run left {left} or lost {lost}")
        return known, trace


def write_at(name, step, known):
    chats, change, *_ = WRITES[name]
    with Home(chats.__name__, f"write-{list(WRITES).index(name)}-{step}") as home:
        home.logtrim("--delete", at=step, do=change)
        written = [LATE] if (home.dir / "written").exists() else []
        if not written and step == 1:
            raise SystemExit(f"{name}: the change does nothing")
        if len(home.trace()) < step:
            return None
        lost = home.lost([*known, *written])
        if any(message != LATE for message in lost):
            raise SystemExit(f"BREAK {name} at {step}: lost earlier messages {lost}")
        return lost, bool(written)


def stop_at(chats, step, known):
    _, after = GOES_ON[CHATS[chats]]
    seed = "stop-" + chats if CHATS[chats] in RETRIES else chats
    with Home(seed, f"stop-{chats}-{step}") as home:
        if seed == chats:
            before_stop(home, chats)
        if home.logtrim("--delete", "--now", AFTER_WAIT, at=step, do="kill", wal=1).returncode != -9:
            return None
        added = home.write(after, AGAIN)
        if chats == "t3_child":
            text = "Child continued after interruption"
            added += home.write(add(f".codex/sessions/*/*/*/rollout-*-{CHILD}.jsonl",
                                    codex_line(text, "child-again", 11)), text)
        if added and chats != "t3_claude":
            if "Only in T3" not in home.originals():
                before = home.originals()
                result = home.logtrim("--delete", "--now", iso(ago(-60)))
                if result.returncode != 1 or home.originals() != before:
                    raise SystemExit(f"{chats}: changed provider did not hold after T3 deletion at {step}")
                saved = home.read_texts()
                if any(m not in before or m in saved for m in added):
                    raise SystemExit(f"{chats}: late provider text must stay only in the original at {step}")
                return [m for m in known if m not in saved], True
            for n, text in enumerate(added, 10):
                if not home.write(t3_says(text, f"again-{n}", n), text):
                    raise SystemExit(f"{chats}: missing matching T3 write")
        return home.finish([*known, *added]), True


class Sweep:
    def __init__(self, pool, run, about, plain):
        self.known, self.trace = plain
        self.next = lambda step: pool.submit(run, about, step, self.known)
        self.jobs = [self.next(step) for step in range(1, len(self.trace) + 2)]

    def finish(self):
        while self.jobs[-1].result() is not None:
            self.jobs.append(self.next(len(self.jobs) + 1))
        lost = [job.result() for job in self.jobs]
        self.steps = sum(l is not None for l in lost)
        if self.steps < len(self.trace) or any(result is None for result in lost[:self.steps]):
            raise SystemExit(f"missing interruption or write step ({self.steps} of {len(self.trace)})")
        self.bad = [step for step, result in enumerate(lost, 1) if result and result[0]]
        self.written = {step for step, result in enumerate(lost, 1) if result and result[1]}
        return self

    def tell(self, bad):
        for step in sorted({bad[0], bad[-1]}):
            print(f"           right before step {step}: {self.trace[min(step, len(self.trace)) - 1]}")


def main():
    sys.stdout.reconfigure(line_buffering=True)
    (WORK / "stubs").mkdir()
    for name, text in STUBS.items():
        (WORK / "stubs" / f"fake-{name}").write_text(text)
        (WORK / "stubs" / f"fake-{name}").chmod(0o755)
    problems = 0
    with ProcessPoolExecutor(min(8, len(os.sched_getaffinity(0)))) as pool:
        list(pool.map(seed, [name for name, fn in CHATS.items() if fn not in RETRIES]))
        list(pool.map(seed, [fn.__name__ for fn in RETRIES]))
        plain = dict(zip(CHATS, pool.map(baseline, CHATS)))
        first_save()
        interrupted_request()
        interrupted_request(with_lists=True)
        unreadable(plain["t3_claude"][1])
        for chats in ["t3_claude_twice", "claude_twice"]:
            problems += interrupted_copies(chats)
        writes = {name: Sweep(pool, write_at, name, plain[chats.__name__])
                  for name, (chats, *_) in WRITES.items()}
        used = [chats.__name__ for chats in GOES_ON]
        stops = {chats: Sweep(pool, stop_at, chats, trace)
                 for chats, trace in zip(used, pool.map(baseline, used, [True] * len(used)))}
        for name, (_, _, most) in WRITES.items():
            sweep = writes[name].finish()
            quiet = cleanup_start(sweep.trace)
            early = [step for step in sweep.bad if step <= quiet]
            late = [step for step in sweep.bad if step > quiet]
            if name == T3_COPY and any(sweep.trace[i - 1] == "list /home/.t3/userdata" for i in late):
                most += 1
            problems += bool(early) + (len(late) > most)
            before = sum(i <= quiet for i in sweep.written)
            if not before:
                raise SystemExit(f"{name}: no writes before cleanup")
            print(f"  {'BREAK   ' if early else 'ok      '} {name}, {before} writes in {quiet} attempts before "
                  f"cleanup: {f'lost at {len(early)}' if early else 'never lost'}")
            if early:
                sweep.tell(early)
            print(f"  {'LONGER  ' if len(late) > most else 'outside '} ... {len(sweep.written) - before} writes "
                  f"in {sweep.steps - quiet} attempts during cleanup: lost at {len(late)}"
                  + (f". It was {most}" if len(late) != most else ""))
            if late and (len(late) > most or "-v" in sys.argv):
                sweep.tell(late)
        for chats, sweep in stops.items():
            sweep.finish()
            print(f"  {'BREAK   ' if sweep.bad else 'ok      '} logtrim stopped at each of {sweep.steps} steps "
                  f"({chats}, append before stop and again if still present), then another run{': lost' if sweep.bad else ''}")
            if sweep.bad:
                problems += 1
                sweep.tell(sweep.bad)
    sys.exit(1 if problems else 0)


if __name__ == "__main__":
    main()
