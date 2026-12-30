# Check provider changes without archiving provider text

`logtrim` tracks the location of each standalone Claude Code and Codex log and doesn't read its messages. For a standalone OpenCode session, it also saves a checkpoint of the message rows. The archive holds zero conversation entries for all of them.

## Sub-features

Check different copies, truncation, rewritten turns, a broken first record, edits, missing rows and retries.

## How to get to it (user POV)

Run `logtrim sync` again after a standalone session changes. Search for the provider-only words.

## Driving it with check

Preconditions: Each case uses its own invented session. Compare checkpoint hashes and locations in `steps.txt`. Exact and ranked searches must return no chats for the markers.

- Run `.agents/skills/verify-archive-integrity/check claude`. A second copy substitutes Drizzleledger for Juniperledger. The different copy, the different copy alone, a retry, truncation and a broken line all sync with exit code 0. The archive changes only the location, once the first copy is gone.
- Run `.agents/skills/verify-archive-integrity/check codex`. Rewriting the earlier Aspenledger turn and adding a rollback both sync with exit code 0. Breaking the first record makes `logtrim` report `invalid Codex session header` for that log with exit code 1. A new T3 message in another chat is still saved in the same run. Restoring the record allows sync.
- Run `.agents/skills/verify-archive-integrity/check opencode`. Editing Elmledger to Palmledger and removing Oakledger each change the checkpoint. A retry leaves it stable.

## Gotchas

Zero search results alone could mean the session was never seen. Check that the source is present and has zero saved entries. A Claude Code or Codex checkpoint is an encoded empty string, so its hash stays the same when the log changes. For changes after a T3 owner disappears, use [save before delete](../../verify-logtrim-delete/SKILL.md).
