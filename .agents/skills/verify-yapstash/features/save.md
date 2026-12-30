# Save chats

`logtrim sync` saves T3 Code messages and tracks Claude Code and Codex sessions and checks OpenCode history. It leaves out tool calls, their output and thinking, replaces passwords and keys, and deletes nothing.

## Sub-features

- `save-first` writes a fresh archive.
- `save-again` finds nothing new when nothing changed.
- `save-new` saves only the messages that were added.
- `save-redact` replaces a password with `[redacted]`.
- `save-skip` leaves out tool calls, their output and thinking.
- `save-damaged` leaves standalone logs alone, even if they are truncated.
- `save-index` indexes searchable messages in the same transaction as its text. `control-yapstash check` makes the index refuse a write, and expects the next save to save the message.
- `save-rebuild` makes the word index again from the saved text. `control-yapstash check` damages the index, runs `logtrim rebuild-index` twice and compares the answers.
- `save-forks` reconstructs nested Codex history and holds a delegate's edited copy for review.

## How to get to it (user POV)

- Run `logtrim sync` in a terminal, or let the daily automation run it.
- Run `logtrim sync --home DIR --db FILE` for another home folder.
- `logtrim sync --delete providers-and-t3` also saves first. See [Delete old logs](delete.md).

## Driving it with control-yapstash

Preconditions:

- A new run. `doctor` says `saved chats: none yet`.

- **List the originals.** Run `control-yapstash originals --label before`. It lists 10 files, 4 threads, 2 Codex chats and 2 OpenCode sessions.
- **First save.** Run `control-yapstash run --label first -- logtrim sync`. It prints `Tracking 9 chats across 13 originals`, `T3 entries in chats awaiting cleanup: 7` and `Updated 9 chat records`, with exit code 0. It called no programs.
- **Save again.** Run `control-yapstash run --label again -- logtrim sync`. It prints `Updated 0 chat records`.
- **Standalone text.** Run `control-yapstash run -- yapstash search "lock screen"`. Neither the standalone provider chat nor the active T3 Code thread appears.
- **New message.** Run `control-yapstash say t3:wallpaper "Use ISO dates"`, then `control-yapstash run -- logtrim sync`. Expect one more T3 Code entry. The open thread stays hidden.
- **Damaged log.** Run `control-yapstash damage claude:7e4a1000-0000-4000-8000-000000000004`, then `control-yapstash run -- logtrim sync`. The original stays on disk.
- **Redaction.** Run `control-yapstash run --t3 -- logtrim sync --delete providers-and-t3`, then `control-yapstash run -- yapstash search docker --who human`. The message ends with `password=[redacted]`.
- **Excluded text.** Run `control-yapstash check`. It adds a tool argument, command output and reasoning to the Docker thread in T3. After cleanup, the Docker prompt must be searchable and the three markers must return zero matches. The standalone Claude fixture alone cannot establish this.

Run the following steps twice. Use `control-yapstash launch --forks matching` first, then `control-yapstash launch --forks edited` in a fresh run. Run `control-yapstash doctor` after each launch and after each expected failure. Clean up between runs.

- **Save twice.** Run `control-yapstash run -- logtrim sync` twice. Expect Tracking 12 chats across 16 originals and no gains on the second save.
- **Before import.** Run `control-yapstash run -- yapstash search ports --kind all`. There are no T3 Code threads for these logs yet, so nothing matches.
- **Standalone.** Run `control-yapstash run -- logtrim sync --report --delete providers-and-t3 --stays`. Only the three Docker chats are due. All four Codex logs stay.
- **Link to T3.** Run `control-yapstash link-forks` and `control-yapstash run -- logtrim sync`. Expect Tracking 12 chats across 19 originals. Three settled threads now own the Codex sessions. The delegate belongs to the last session.
- **Preview.** Run `control-yapstash originals --label before`, `control-yapstash run -- logtrim sync --report --delete providers-and-t3 --stays` and `control-yapstash originals --label after-report`. The inventories must match. Expect 7 chats due and exit 0 in both cases.
- **Delete.** Run `control-yapstash run --t3 -- logtrim sync --delete providers-and-t3`. Expect the same count and exit code as the preview. Run `control-yapstash originals --label after-delete`. The four Codex logs with IDs ending in 2 through 5 are gone in both cases. Wallpaper stays in both cases.
- **Check saved history.** Run `control-yapstash run -- yapstash search "Ports 22" --kind all`. Both runs return the three deleted T3 Code threads. In both cases, `control-yapstash run -- yapstash search "Ports 23" --kind all` returns nothing.

## Gotchas

- `Tracking` includes standalone provider records. Only T3 messages in chats awaiting cleanup count as entries.
- Only T3 Code supplies text. Editing a copy in the delegate log has no effect on search or cleanup.
- A partial line in a Claude session does not block cleanup. Compare the standalone chat with the settled Docker thread in [Delete old logs](delete.md).
- The secret in the seeded chat is short, so it tests yapstash's own rule. Keys with a known format go through the `redact-secret` library. Its tests are in `crates/store/src/redact.rs`.
- Two `logtrim` runs at once are too quick to catch by hand here. `only_one_logtrim_runs_at_a_time` in `crates/logtrim/tests/cli.rs` covers it.
