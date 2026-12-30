# yapstash

[![Platform: Linux](https://img.shields.io/badge/platform-Linux-blue)](docs/setup.md)
[![Built with Rust](https://img.shields.io/badge/built_with-Rust-orange?logo=rust)](Cargo.toml)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)

**Give your agents all the context. Lose the bloat.**

Agents perform best when you give them [the full context](https://hatchery.build/blog/the-bitter-lesson-for-agent-memory). yapstash lets you search the conversations you saved from T3 Code, while keeping your logs small. Built for developers who use [T3 Code](https://github.com/pingdotgg/t3code).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/whats-in-a-log-dark.svg">
    <img src="docs/images/whats-in-a-log-light.svg" width="100%" alt="What's inside a Claude/Codex log: 59% tool output and screenshots, 29% bookkeeping, 9% thinking and tool calls. Only 3% is what was said.">
  </picture>
</p>

## What you get

- **Search your past T3 Code chats.** Ask any agent "how did we fix Docker on my laptop last time?" and the agent finds the chat where you fixed it.
- **Free up disk space.** Settling a thread in T3 Code doesn't delete anything, so your logs keep growing. yapstash saves the conversation and can delete the original logs. The saved copy is about 99% smaller.
- **Pay nothing to save a chat.** Memory platforms like Mem0 use a paid AI model to take notes on every chat. yapstash saves the chat itself, and on 600 test tasks, [searching full chats worked better and cost less](docs/why.md#why-not-use-a-normal-memory-platform).
- **Keep your chats on your computer.** They're saved in one local file.

## Set up yapstash

Paste this into T3 Code:

```text
Set up yapstash on this computer by following docs/agent-install.md in
https://github.com/0xabrar/yapstash.
Read the whole file first. Tell me what you will change, then wait for my OK.
Don't turn on deletion unless I say yes to it separately.
```

Your agent installs yapstash and schedules it to run every day with a T3 Code automation. It asks you [which providers to include](docs/configuration.md#choose-which-providers-and-projects-to-include) out of Claude Code, Codex, and OpenCode. It also asks whether your agents should search through an MCP server, a skill, or both.

To set up yapstash yourself instead, follow [Set up by hand](docs/setup.md).

## Use the command line

**Updating an existing installation?** Pause daily cleanup and follow the [update steps](docs/agent-install.md#update-yapstash) to preserve your project exclusions and retention periods.

You can also run everything yourself. With [Rust](https://rustup.rs) and a C compiler installed:

```sh
cargo install --locked --root "$HOME/.local" --git https://github.com/0xabrar/yapstash yapstash logtrim
```

Cargo puts both programs in `~/.local/bin`. If your shell can't find them, see [the install notes](docs/setup.md#install).

You now have two commands. `logtrim` saves your chats and deletes old logs:

```sh
logtrim sync            # save new messages
logtrim sync --report   # preview what would be deleted
logtrim config edit     # change the settings
```

`yapstash` searches your saved chats:

```sh
yapstash search --words login page broken  # find a chat you vaguely remember
yapstash search login                      # find every mention
yapstash search login --who human          # only what you said
yapstash search login --since 2026-12-01   # only since a date
yapstash search login --titles             # find a chat by its title
yapstash read t3:3f2a91c0              # open a chat by its ID
```

A search finds every thread that yapstash saved and then deleted from T3 Code. Your active and settled threads are still in T3 Code, so the skill and the MCP server tell your agent to use T3 Code's own search for those.

yapstash saves [the conversation that T3 Code recorded](docs/how-it-works.md#what-yapstash-saves), and nothing from the Claude Code, Codex, or OpenCode logs.

Add `--help` to any command to see all its options.

## Deleting old logs

Deletion is off until you turn it on. To turn it on, ask your agent to add `--delete providers` to the daily automation. Once deletion is on, yapstash waits 7 days after a thread is settled or archived in T3 Code before deleting its logs. The thread itself stays in T3 Code. Chats [outside T3 Code](docs/how-it-works.md#chats-outside-t3-code) stay on disk and out of the archive. You can [change the wait, the schedule, and which projects it skips](docs/configuration.md).

To keep T3 Code small too, turn on **Settings → Labs → Delete old tool calls** in T3 Code v0.1.18 or later. That removes most of the bulk, so we recommend keeping your threads there. If you still want to delete them, use `--delete providers-and-t3`.

**You can't undo a deletion**, so run `logtrim sync --report` first. Threads that are running or have an open pull request [always stay](docs/how-it-works.md#what-yapstash-never-deletes).

## Documentation

- [Why we built yapstash](docs/why.md)
- [How yapstash works, and what it deletes](docs/how-it-works.md)
- [Privacy](docs/how-it-works.md#privacy)
- [Set up by hand](docs/setup.md)
- [Settings](docs/configuration.md)
- [How yapstash works inside](docs/internals.md)
- [Working on the code](AGENTS.md)

## License

[MIT](LICENSE)
