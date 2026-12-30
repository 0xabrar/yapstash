# AGENTS.md

yapstash saves T3 Code conversations and makes them searchable after removal from T3 Code. LogTrim checks Claude Code, Codex, and OpenCode records for cleanup. It's a Rust workspace that runs on Linux.

This file is for changing the code. To install yapstash for someone, follow [docs/agent-install.md](docs/agent-install.md) instead.

## Commands

Run Cargo from this checkout so it reads [.cargo/config.toml](.cargo/config.toml). Each invocation defaults to six build jobs. Linux can schedule builds and tests on any CPU the process is allowed to use.

On a smaller sandbox, match the job count to its CPU allowance to save memory, for example `cargo test -j 2` on two CPUs.

Run all three before you commit:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

While you work, test one crate or one test:

```sh
cargo test -p extract
cargo test -p logtrim only_one_logtrim_runs_at_a_time
```

Try a change on a test folder, never on a real home folder:

```sh
cargo run -p logtrim -- sync --home DIR --db FILE
cargo run -p yapstash -- --home DIR --db FILE search "some words"
```

## Where things are

| Path | What it does |
|---|---|
| `crates/extract` | Reads the originals: Claude and Codex logs, T3 Code threads, and OpenCode sessions. To add a reader, copy `src/example.rs`. |
| `crates/store` | Holds the database of saved chats, and removes secrets before saving. |
| `crates/logtrim` | Saves chats and deletes originals. It is the only program that writes to the database. |
| `crates/yapstash` | Searches and reads saved chats, and runs the MCP server. It is built without the code that can write. |
| `.agents/skills/yapstash` | The skill that teaches agents to search. `.claude/skills` links to it. |
| `docs/agent-install.md` | The steps an agent follows to install yapstash. |

Before you change one of these, read its page:

- How anything is saved: [crates/store/README.md](crates/store/README.md)
- Search and the MCP server: [crates/yapstash/README.md](crates/yapstash/README.md)
- What gets deleted, and when: [docs/how-it-works.md](docs/how-it-works.md) and [docs/internals.md](docs/internals.md)

## Always

- Before the code deletes a T3 Code thread, make it read the thread again and check it against the saved copy. For a Claude Code or Codex log, check that it belongs to the thread and that the file hasn't changed since the check. For an OpenCode session, check that it hasn't changed since the last save. If anything is unclear, keep the original and report why.
- Raise a reader's `VERSION` in `crates/extract` when it would read an old record differently. `logtrim` then reads all of that reader's chats again. This has no effect for Claude Code and Codex, because `logtrim` doesn't read their messages.
- When an app adds a kind of record, read it or add it to what its reader in `crates/extract` leaves out: the `LEFT_OUT` lists for logs, and the queries at the top of `t3.rs` and `opencode.rs` for databases. Leave it out only if nothing in it was said by a person or an agent. `crates/extract/tests/drift.rs` checks both.
- Keep every saved chat readable. Once its originals are gone, the saved copy is the only one.
- Invent the chats in tests, and put them in a temporary folder. `crates/logtrim/tests/cli.rs` shows how.
- When a command or setting changes, update the docs and the skill in the same commit.
- Write commit messages like `fix(logtrim): keep chats with an open pull request`.

## Ask first

- Changing the database format
- Deleting anything that `logtrim` keeps today
- Updating `redact-secret`, which is pinned to one version

## Never

- Run `logtrim sync --delete` on a real home folder to try something out. Nobody can bring back what it deletes.
- Put real chats, passwords, or keys in tests, issues, or commits.
- Let `yapstash` write to the database.
