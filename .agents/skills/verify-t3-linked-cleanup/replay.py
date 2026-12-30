import json
import re
import sqlite3
import subprocess
import sys
import uuid
from datetime import datetime, timedelta, timezone
from pathlib import Path

control = Path(__file__).resolve().parents[1] / "verify-yapstash/control-yapstash"
sys.dont_write_bytecode = True
sys.path.insert(0, str(control.parent))
from world import World, ago

delete = ("logtrim", "sync", "--delete", "providers-and-t3", "--only", "t3:docker")


def replay(case):
    conflict = case == "conflict"
    start = subprocess.check_output([control, "launch"], text=True)
    run = re.search(r"^run +(.+)$", start, re.M)[1]
    home = Path(re.search(r"^home +(.+)$", start, re.M)[1])

    def call(action, *args, code=0, expect=()):
        result = subprocess.run([control, action, "--run", run, *args], text=True, stdout=subprocess.PIPE)
        if result.returncode != code or any(s not in result.stdout for s in expect):
            raise RuntimeError(result.stdout)
        if code:
            call("doctor")
        return result.stdout.partition("--- evidence ")[0]

    def requests(expected, *args, **kwargs):
        text = call("run", "--t3", *args, **kwargs)
        got = re.findall(r"^thread.delete (.+)$", text, re.M)
        if sorted(got) != sorted(expected):
            raise RuntimeError(text)

    try:
        call("doctor")
        db = home / ".t3/userdata/statev2.sqlite"
        if home.parent.name != run or db.resolve() != db or not db.is_file():
            raise RuntimeError("Expected an isolated T3 fixture")
        if case == "history":
            history(World(home), call)
            return
        with sqlite3.connect(db) as conn:
            conn.execute("INSERT INTO orchestration_v2_projection_context_transfers "
                         "(source_thread_id, target_thread_id, type) VALUES ('docker', 'docker-delegate', 'fork')")
        side = {"parentThreadId": "wallpaper" if conflict else "docker",
                "relationshipToParent": "fork", "sideChat": True}
        call("t3-set", "docker-delegate", json.dumps({"lineage": side, "settledAt": None, "settledOverride": None}))
        if not conflict:
            fork = {"parentThreadId": "docker-delegate", "relationshipToParent": "fork"}
            call("t3-set", "docker-notes", json.dumps({"lineage": fork, "settledAt": None, "settledOverride": None}))
        call("run", "--", "logtrim", "sync")
        before = call("originals", "--label", "before")
        reason = "deleting it would delete a chat" if conflict else "not settled or archived"
        requests([], "--", *delete, expect=["0 chats were deleted", reason])
        if call("originals", "--label", "held") != before:
            raise RuntimeError("A held cleanup changed an original")
        if conflict:
            print("Conflicting side-chat transfer blocked before sending any T3 request")
            return
        old = datetime.now(timezone.utc) - timedelta(days=10)
        call("t3-set", "docker-notes", json.dumps({"settledAt": old.isoformat(), "settledOverride": "settled"}))
        if case == "pin":
            with sqlite3.connect(db) as conn:
                conn.execute("""CREATE TRIGGER pin_fork AFTER UPDATE OF deleted_at
                                ON orchestration_v2_projection_threads
                                WHEN NEW.thread_id = 'docker' AND NEW.deleted_at IS NOT NULL
                                BEGIN
                                  UPDATE orchestration_v2_projection_threads
                                  SET payload_json = json_set(payload_json, '$.pinnedAt', NEW.deleted_at)
                                  WHERE thread_id = 'docker-notes';
                                END""")
            requests(["docker"], "--", *delete, expect=["pinned", "T3 Code removed 2 of its threads"])
            call("originals", "--label", "pinned", expect=["docker  deleted", "docker-delegate  deleted",
                                                           "docker-notes  there", "ses_docker  there"])
            print("Pinning the fork during the parent delete protected the fork and its provider log")
            return
        requests(["docker", "docker-notes"], "--fail", "opencode", "--", *delete, code=1,
                 expect=["opencode was told to fail"])
        call("originals", "--label", "interrupted", expect=["docker  deleted", "docker-delegate  deleted",
                                                            "docker-notes  deleted", "ses_docker  there"])
        requests([], "--", "logtrim", "sync", "--delete", "providers-and-t3")
        after = call("originals", "--label", "retry", expect=["wallpaper  there"])
        if "ses_docker  there" in after:
            raise RuntimeError("Retry left the provider log behind")
        call("mcp", "search", "docker", "--kind", "all", expect=["4 messages in 3 chats"])
        requests([], "--", "logtrim", "sync", "--delete", "providers-and-t3", expect=["0 chats were deleted"])
        print("Open fork held, two requests when due, interrupted cleanup recovered, archive searchable")
    finally:
        print(call("cleanup"), end="")


def history(world, call):
    def original(driver, name):
        uid = uuid.uuid5(uuid.NAMESPACE_DNS, name)
        turns = [("user", "Transcript " + name, ago(16))]
        if driver == "codex":
            world.codex_log(str(uid), "/work/homelab", turns, "vscode")
        elif driver == "claudeAgent":
            world.claude(str(uid), "/work/homelab", turns)
        else:
            world.session("ses_" + uid.hex, name, "/work/homelab", turns)
            return "ses_" + uid.hex
        return str(uid)

    def thread(tid, driver, session, due):
        world.thread(tid, "homelab", tid, driver, session, ago(10) if due else None)
        world.t3_says(tid, 1, "user", "History " + tid, ago(15))

    removed, kept, saved = [], [], []
    for driver in ("codex", "claudeAgent", "opencode"):
        for shared in (True, False):
            tid = driver + ("-shared" if shared else "-solo")
            old, new = (original(driver, tid + suffix) for suffix in ("-old", "-new"))
            thread(tid, driver, new, not shared)
            for n, sid in enumerate((old, new)):
                suffix = "-new" if n else "-old"
                world.t3_says(tid, n + 2, "user", "Transcript " + tid + suffix, ago(14 - n))
                payload = {"providerThreadId": "pt-" + tid, "nativeThreadId": sid, "status": "completed"}
                world.t3.execute(
                    "INSERT INTO orchestration_v2_projection_run_attempts VALUES (?, ?, ?, ?)",
                    [f"{tid}-{n}", tid, "work-" + driver, json.dumps(payload)],
                )
            if shared:
                thread(tid + "-import", driver, old, True)
                kept.extend([old, new])
            else:
                removed.extend([old, new])
                saved.append(tid)

    call("originals", "--label", "before", expect=removed + kept)
    call("run", "--", "logtrim", "sync")
    call("run", "--", "logtrim", "sync", "--report", "--delete", "providers-and-t3", expect=saved)
    output = call("run", "--t3", "--", "logtrim", "sync", "--delete", "providers-and-t3")
    requests = set(re.findall(r"^thread.delete (.+)$", output, re.M))
    if requests != {"docker", *saved}:
        raise RuntimeError(output)
    after = call("originals", "--label", "after", expect=kept)
    if any(sid in after for sid in removed):
        raise RuntimeError(after)
    for tid in saved:
        call("mcp", "read", "t3:" + tid, "--last", "4",
             expect=["t3:" + tid, "History " + tid, "Transcript " + tid + "-old", "Transcript " + tid + "-new"])
    print("Earlier transcripts stayed with open owners and remained readable after eligible deletion")


replay("history")
replay("conflict")
replay("pin")
replay("retry")
