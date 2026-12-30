"""Measure ordinary provider log reads in an isolated, invented home."""

import argparse
import json
from pathlib import Path
import runpy
import subprocess
import sys

skill = Path(__file__).resolve().parents[1] / "verify-yapstash"
sys.path.insert(0, str(skill))
controller = runpy.run_path(str(skill / "control-yapstash"))
world = controller["world"]


def pad(path):
    record = json.loads(path.read_text().splitlines()[-1])
    with path.open("a") as log:
        for i in range(512):
            text = f"ProviderOnlyMarker {i} " + "x" * 4096
            if record["type"] == "assistant":
                record["parentUuid"] = record["uuid"]
                record["uuid"] = f"pad-{i}"
                record["message"].update(id=f"msg-{i}", content=text)
            else:
                record["ordinal"] += 1
                record["payload"]["id"] = f"msg-{i}"
                record["payload"]["content"][0]["text"] = text
            print(json.dumps(record), file=log)


def sync(run, stage, expected, *flags):
    trace = run.dir / "trace"
    cmd = ["/usr/bin/strace", "-qq", "-yy", "-s", "0", "-o", trace,
           "-e", "trace=read,pread64,readv,mmap", run.dir / "bin/logtrim", "sync", *flags]
    if "--delete" in flags and "--report" not in flags:
        cmd = ["/usr/bin/python3", "-I", "/verify/world.py", *cmd]
    output = subprocess.check_output(run.isolated(*cmd), env=run.env(), text=True)
    if expected not in output:
        sys.exit(f"{stage} expected {expected!r}, got {output}")
    claude = codex = 0
    for line in trace.read_text().splitlines():
        if ".jsonl>" not in line or not ("/.claude/projects/" in line or "/rollout-" in line):
            continue
        if "mmap(" in line:
            sys.exit(f"unmeasured log mapping: {line}")
        count = int(line.rsplit(" = ", 1)[1])
        if "/.claude/projects/" in line:
            claude += count
        else:
            codex += count
    print(f"{stage}: Claude {claude:,} B, Codex {codex:,} B")
    if claude or not 0 < codex < 256 * 1024:
        sys.exit("expected only Codex header reads on this fixture")


def check(run):
    (run.dir / "fails").write_text("")
    world.World(run.home).claude(world.WALLPAPER, "/work/desk",
                                 [("assistant", "padding", world.ago(1))])
    for session in (world.DOCKER, world.DELEGATE, world.WALLPAPER):
        [path] = run.home.rglob(f"*{session}.jsonl")
        pad(path)
    protected = {p: controller["sha"](p) for p in run.home.rglob("*.jsonl")
                 if world.DOCKER not in p.name and world.DELEGATE not in p.name
                 and p.name != "session_index.jsonl"}
    sync(run, "save", "Updated 9 chat records")
    sync(run, "repeat", "Updated 0 chat records")
    sync(run, "preview", "3 chats would be deleted", "--report", "--delete", "providers-and-t3", "--stays")
    sync(run, "cleanup", "3 chats were deleted", "--delete", "providers-and-t3")
    for path, before in protected.items():
        if controller["sha"](path) != before:
            sys.exit(f"protected file changed: {path}")
    for session in (world.DOCKER, world.DELEGATE):
        if list(run.home.rglob(f"*{session}.jsonl")):
            sys.exit(f"eligible log survived: {session}")
    for word, result in [("docker", "4 messages in 3 chats"), ("ProviderOnlyMarker", "0 messages in 0 chats")]:
        cmd = run.command("yapstash", ["search", word, "--kind", "all"])
        if result not in subprocess.check_output(cmd, env=run.env(), text=True):
            sys.exit(f"unexpected search result for {word}")
    print(f"Search passed and {len(protected)} protected files stayed unchanged.")


if __name__ == "__main__":
    run = controller["prepare"]()
    try:
        check(run)
    finally:
        controller["cleanup"](argparse.Namespace(run=run.id))
