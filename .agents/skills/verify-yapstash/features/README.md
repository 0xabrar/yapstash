# yapstash verification map

This folder is the maintained source for verifying what a user can do with yapstash. Read this page before you drive anything, then follow the feature's file.

## Baseline preconditions

- `control-yapstash launch` printed `ready`, and `control-yapstash doctor` exits with 0.
- Each file starts from a new run unless it says otherwise. Most recipes delete or change chats, so don't run two files in one run.
- Never drive a home that `launch` didn't make.

## The seeded chats

All of them are invented. Dates are relative to the launch, so the default wait of 30 days works without `--now`.

| Original | What it is | With `--delete providers-and-t3` |
|---|---|---|
| `t3:docker`, `claude:d0c4e000-0000-4000-8000-000000000001` | T3 Code thread "Fix Docker on the laptop" in project "Homelab", settled 40 days ago | Goes, with its delegates |
| `t3:docker-delegate`, `codex:01a00000-0000-7000-8000-000000000001` | Its delegate in Codex | Goes with it |
| `t3:docker-notes`, `opencode:ses_docker` | Its delegate in OpenCode | Goes with it |
| `t3:wallpaper`, `claude:a11ba9e0-0000-4000-8000-000000000005` | Open T3 Code thread. Has the words "wallpaper" and "lock screen". | Stays |
| `claude:10c45c00-0000-4000-8000-000000000002` | Claude app chat "Lock screen clock", archived 40 days ago. Has a password, a tool call, tool output and thinking. | Stays |
| `claude:4ece4700-0000-4000-8000-000000000003` | Claude app chat "Night dimming", archived 2 days ago | Stays even with a 1-day wait |
| `claude:7e4a1000-0000-4000-8000-000000000004` | Claude Code in a terminal, 30 days ago | Stays |
| `codex:01a00000-0000-7000-8000-000000000002` | `codex exec`, 40 days ago. Has the word "ports". | Stays |
| `opencode:ses_notes` | OpenCode outside T3 Code, 20 days ago | Stays |

That is 13 originals of 9 chats. OpenCode also has undo files for a project without a session.

With `launch --forks matching` or `launch --forks edited`, the Codex chat about ports has a fork, a fork of that fork and a delegate of the second fork. That makes 16 originals of 12 chats. Use the Save chats recipe to check the inherited messages and the effect of editing the delegate's copy.

## Driving conventions

- `control-yapstash` stands for `.agents/skills/verify-yapstash/control-yapstash`, run from the root of the repository.
- Treat every command as literal.
- Add `--label` to name the evidence after what it shows.

## Proof and skip reporting

- Keep the transcript of the action and of the state after it.
- Prove a deletion with `originals` before and after, and with a search.
- Name the sub-feature and the entry point with each piece of evidence.
- If you can't reach something, report the command you tried and the precondition that is missing. Don't count it as verified because another path worked.

## Feature entry contract

Each file has an H1 and one paragraph, then these four H2s in order: `Sub-features`, `How to get to it (user POV)`, `Driving it with control-yapstash`, `Gotchas`. The third starts with `Preconditions:`, and each of its bullets pairs an action with the exact command and what you should see.

## Features

- [Save chats](save.md): `logtrim sync`, what is kept, what is left out, and new messages
- [Search and read](search-and-read.md): the `yapstash` command
- [MCP server](mcp.md): the same two tools for agents
- [Delete old logs](delete.md): `--report`, `--delete providers`, `--delete providers-and-t3`, and everything that must stay
- [Settings](settings.md): `logtrim config`, the wait, and leaving things out
