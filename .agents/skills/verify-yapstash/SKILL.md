---
name: verify-yapstash
description: Drive the real yapstash and logtrim programs, including the MCP server, in a throwaway home with invented chats, and keep transcripts as proof. Use after changing yapstash's code, before saying that a change to saving, searching, reading, the MCP server, settings or deletion works, or to reproduce a bug in them. For searching the user's own past chats, use the yapstash skill instead.
---

# Verify yapstash

Run this from the root of a trusted Linux checkout. It needs Git, the project's Rust toolchain, Python 3.9+ at `/usr/bin/python3` with SQLite JSON functions, and Bubblewrap (`bwrap`) with working user namespaces. No provider apps, accounts, personal chats or agent-specific settings are needed.

```sh
.agents/skills/verify-yapstash/control-yapstash check
```

This builds the real `logtrim` and `yapstash`, seeds nine invented chats, and checks saving twice, redaction, MCP read, a deletion preview, deletion and finding deleted messages through MCP. It compares the remaining files and their hashes, checks which sessions survived and verifies that the OpenCode database shrank. It exits nonzero on failure and removes the run while keeping transcripts. For a change to a specific feature, also follow its [recipe](features/README.md) in a fresh run. It also checks that standalone originals survive a one-day wait and that importing a saved Claude session into T3 changes when cleanup is allowed.

The check also adds ordinary tool input, command output and reasoning to a T3 thread and verifies that none appear in search. It repeats a set of CLI and MCP searches with the word index, with a damaged one and after `logtrim rebuild-index`, and compares the answers. It also makes the index refuse a write during a rebuild and a save, and checks that neither leaves half of its work.

The last check adds a thread where only Codex saved the reply. It verifies that CLI and MCP searches exclude the provider-only reply after cleanup. The T3 Code prompt remains readable.

Cargo builds on the host with six build jobs by default. The copied binaries inherit the sandbox’s CPU allowance. The controller keeps a separate build cache for each checkout in the temporary folder. Each invocation of the built programs runs in Bubblewrap with a disposable home, its own process list and private loopback for the fake T3 server. The host's home and network are unavailable to those programs. The provider commands are stand-ins. Never point a verification command at real chats.

If an outer sandbox blocks namespace creation, request permission to rerun the same controller command outside that sandbox. In Codex Auto, use `require_escalated` for that invocation. Keep Bubblewrap enabled. If permission or namespaces are unavailable, report the check as blocked. Never run the binaries directly as a workaround.

Below and in [features](features/README.md), `control-yapstash` stands for `.agents/skills/verify-yapstash/control-yapstash`.

## Launch

```sh
control-yapstash launch
```

This builds both programs, copies them into a new run, and seeds its home. It is ready when it prints `ready`, with the run's ID, home and evidence folder. Nothing is saved yet, so most journeys start with `control-yapstash run -- logtrim sync`.

There is no server to keep alive. Each command starts a program and waits for it.

For [nested Codex history](features/save.md), use `control-yapstash launch --forks matching` or `control-yapstash launch --forks edited`. Each adds two forks and a delegate to the nine usual chats. Only the delegate's copy of one reply differs between the two cases.

Several runs can exist at once. Then every command needs `--run ID`, right after its name.

## Doctor

```sh
control-yapstash doctor
```

It changes nothing, and exits with 1 if a line starts with `BAD`. Run it first when anything looks off. `programs match the source` is `BAD` after you edit the code: clean up and launch again, or you verify the old build.

## Drive

| Command | What it does |
|---|---|
| `run -- logtrim sync --report` | Preview provider cleanup. Add `--delete providers-and-t3` to preview both. |
| `run -- logtrim sync --delete providers` | Delete eligible provider sessions and keep T3 Code threads. |
| `run --t3 -- logtrim sync --delete providers-and-t3` | Delete eligible provider sessions and T3 Code threads. Without `--t3`, T3 Code is closed. |
| `run --fail codex -- logtrim ...` | `codex`, `opencode` or `t3` fails when `logtrim` calls it |
| `run --env NAME=VALUE -- ...` | Sets `VISUAL` or `EDITOR` for `config edit` |
| `mcp search docker --kind all` | Starts `yapstash mcp`, calls one tool, and prints both sides. Also `mcp --list` and `mcp --raw JSON`. |
| `originals --label before` | Lists every log, thread and session in the home, with a hash of each file |
| `say claude:ID "text"` | Adds a message to a chat. Also `t3:ID`. |
| `damage claude:ID` | Ends a log in the middle of a line |
| `t3-set THREAD JSON` | Changes a T3 Code thread, such as `'{"pinnedAt": "2026-12-01T10:00:00.000Z"}'` |
| `link-forks` | Gives the nested Codex example three settled T3 threads after a standalone save |
| `settings 'delete = true'` | Replaces the settings file with this text, without checking it |

Options such as `--label` go before `--` or the tool's name. For a state that has no command, edit the files in the printed home.

[features/README.md](features/README.md) lists the seeded chats and has a recipe for each feature. Drive every entry point that the feature's file lists. A proof of one doesn't cover the others.

## Evidence

Every `run`, `mcp` and `originals` writes a numbered transcript to the printed evidence folder. Each checkout has its own `verify-yapstash-UID-HASH` directory under `$PROJECT_TMP`, `$TMPDIR` or `/tmp`, in that order. A transcript has the command, stdout, stderr and the exit code. For `logtrim` it also has the provider programs it called and what T3 Code was told. For `yapstash` it says whether the selected database changed, which must never happen.

Include the following in your report.

- the command a user would type
- the state before and after. For `--delete providers-and-t3`, that is `originals` before, `originals` after, and a search that still finds the deleted chat.
- the exit code. `logtrim` exits with 1 when any chat couldn't be saved or deleted, even if the rest went well.
- evidence that a protected chat stayed

Report what you couldn't drive, with the command and the reason.

### What a run here doesn't prove

`codex`, `opencode`, `t3` and T3 Code's server are stand-ins, in `stubs/` and `world.py`. The home has only the tables and fields that yapstash reads today. The following need separate verification.

- a change in how T3 Code, Codex, Claude Code or OpenCode stores chats
- whether the real `codex delete`, `opencode session delete` and T3 Code accept what `logtrim` sends
- speed and memory on a large history

## Cleanup

```sh
control-yapstash cleanup
```

This deletes the run’s home and programs. The evidence and shared build cache for this checkout stay. Run it after a failed attempt too.

The scheduler exits with the command’s sandbox. It cannot attach to a scheduler on the host.

## Keep it honest

If a command, message or rule changes, change the feature file in the same commit. If a reader needs another table or field, add it to `world.py`.
