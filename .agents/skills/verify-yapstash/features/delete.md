# Delete old logs

Both modes save chats before cleanup and respect the configured wait (7 days by default). `--delete providers` keeps every T3 Code thread. `--delete providers-and-t3` also removes eligible threads. `--report` previews provider cleanup unless you specify a mode. It changes nothing.

## Sub-features

- `delete-providers` removes provider sessions while keeping T3 Code threads.
- `delete-report` previews the deletion, and lists what stays with `--stays`.
- `delete-due` deletes finished chats with everything they started.
- `delete-t3-closed` keeps T3 Code's threads while T3 Code isn't running.
- `delete-fails` keeps the log when an app's own delete fails, and finishes on the next run.
- `delete-side` follows settlement through nested side chats and respects an ordinary fork's own settlement.
- `delete-hold` keeps chats that are pinned, in use or missing a verified T3 transcript.
- `delete-some` limits a run with `--only` or `--at-most`.
- `delete-opencode-space` shrinks OpenCode's database and removes unused undo files.

## How to get to it (user POV)

- Run `logtrim sync --report --stays` to preview provider cleanup. Add `--delete providers-and-t3` to preview both.
- Run `logtrim sync --delete providers` for daily cleanup. Use `logtrim sync --delete providers-and-t3` to remove eligible threads too.
- Settle or archive a thread in T3 Code to start the wait. A standalone chat stays even if you archive it in another app.

## Driving it with control-yapstash

Preconditions:

- `control-yapstash run -- logtrim sync` exited with 0.

- **Keep T3 Code threads.** Leave the T3 Code server off. Run `control-yapstash originals --label before`, then `control-yapstash run -- logtrim sync --report`. Compare the preview with `control-yapstash run -- logtrim sync --delete providers`. Expect three provider sessions removed. Run `control-yapstash originals --label providers`. All three Docker threads and the protected chats should remain. Repeat provider cleanup and expect no further deletions.

Start a fresh run and save again for the combined checks.

- **Before.** Run `control-yapstash originals --label before`.
- **Report.** Run `control-yapstash run --label report -- logtrim sync --report --delete providers-and-t3 --stays`. Expect `Fix Docker on the laptop (with 2 it started)` and `3 chats would be deleted`. Wallpaper stays open and five chats stay because they are `outside T3 Code`. The preview also lists one eligible Codex archive. No programs were called.
- **The report changed nothing.** Run `control-yapstash originals --label after-report`. It is the same as `before`.
- **Pinned.** Run `control-yapstash t3-set docker '{"pinnedAt": "2026-12-01T10:00:00.000Z"}'`, then `control-yapstash run --label pinned --t3 -- logtrim sync --delete providers-and-t3 --only t3:docker`. It prints `0 chats were deleted` and `3  pinned`. T3 Code got no command. Undo it with `control-yapstash t3-set docker '{"pinnedAt": null}'`.
- **Standalone.** Run `control-yapstash run --label standalone --t3 -- logtrim sync --delete providers-and-t3 --retention-days 1 --only claude:10c45c00-0000-4000-8000-000000000002 --only codex:01a00000-0000-7000-8000-000000000002`. Expect zero deletions and no provider calls. Run `control-yapstash originals --label after-standalone` and compare it with `before`.
- **T3 Code is closed.** Run `control-yapstash run --label t3-closed -- logtrim sync --delete providers-and-t3`. It prints `0 chats were deleted` and `cannot delete t3:docker: T3 Code is not running`, with exit code 1. The Codex archive step already ran. Check `control-yapstash doctor` before retrying.
- **T3 Code is running.** Run `control-yapstash run --label delete --t3 -- logtrim sync --delete providers-and-t3`. It prints `3 chats were deleted`, with exit code 0. T3 Code got `thread.delete docker`. It called `codex delete --force` and `opencode session delete ses_docker`.
- **After.** Run `control-yapstash originals --label after`. The Docker threads say `deleted` and their logs are gone. Wallpaper and all five standalone chats stay. Their files and app records have the same hashes as `before`.
- **Still searchable.** Run `control-yapstash run --label found -- yapstash search docker --kind all`. It finds 4 messages, each marked `[deleted chat]`.
- **Again.** Run `control-yapstash run --label again --t3 -- logtrim sync --delete providers-and-t3`. It prints `0 chats were deleted` and `3 chats had been deleted before`, and T3 Code got no command.

Start each of these cases in a new run after `control-yapstash run -- logtrim sync`.

- **Limit cleanup.** Run `control-yapstash originals --label before` and `control-yapstash run --t3 -- logtrim sync --delete providers-and-t3 --at-most 0`. Expect no Codex archive or T3 deletion request. Compare `control-yapstash originals --label after-zero` with the first inventory. Repeat with `--at-most 1`. Expect one Codex archive, one `thread.delete docker` and three deleted chats. Check `control-yapstash originals --label after-one` and `control-yapstash run -- yapstash search docker --kind all` for four messages in three chats.

- **An app fails.** Run `control-yapstash run --label codex-fails --t3 --fail codex -- logtrim sync --delete providers-and-t3 --only t3:docker`. Expect `codex was told to fail` and exit code 1. The failure occurs at `codex archive`. Expect zero deletions and no T3 request. Run `control-yapstash doctor` and `control-yapstash originals --label stopped`. All three Docker threads and their logs must remain. Retry with `control-yapstash run --label retry --t3 -- logtrim sync --delete providers-and-t3`. Expect exit 0, one `thread.delete docker` and three deletions. Check `control-yapstash originals --label after` and `control-yapstash run -- yapstash search docker --kind all`. The OpenCode case below covers a failure after T3 deletion.

- **Damaged log.** Run `control-yapstash damage claude:d0c4e000-0000-4000-8000-000000000001`, then `control-yapstash run --label damaged --t3 -- logtrim sync --delete providers-and-t3 --only t3:docker`. The truncated Claude body does not block deletion. Expect three deleted chats and four matches for `yapstash search docker --kind all`.
- **New log format.** Take a `DATE` 10 days from now, such as `2027-01-01T12:00:00Z`, so that a thread with recent messages is due too. Settle another thread with `control-yapstash t3-set wallpaper '{"settledOverride":"settled","settledAt":"2026-12-01T11:00:00.000Z"}'`. Append `{"type":"assistant_v2","message":{"content":"PELICAN reply"}}` as a line to the log `d0c4e000-0000-4000-8000-000000000001.jsonl` in the run's home, then run `control-yapstash run --label new-format --t3 -- logtrim sync --delete providers-and-t3 --now DATE`. Expect four deleted chats and no `assistant_v2` warning. Searching for `PELICAN` returns zero messages.
- **New database format.** Settle `wallpaper` in the same way. With `sqlite3`, run `CREATE TABLE session_v3 (id TEXT)` on `.local/share/opencode/opencode.db` in the run's home, then run `control-yapstash run --label new-table --t3 -- logtrim sync --delete providers-and-t3 --now DATE`. It prints `OpenCode may have changed how it stores chats` with `session_v3`, and `1 chats were deleted`, with exit code 0. Both `docker` in T3 Code and `ses_docker` are still there.
- **Used again.** Run `control-yapstash say t3:docker "One more thing"`, then `control-yapstash run --label used-again --t3 -- logtrim sync --delete providers-and-t3 --only t3:docker`. It prints `3  still within the retention period`.

For the next case, start a fresh default run and run `control-yapstash doctor`. Give the two Docker children different relationships before saving.

- **Open fork.** Run `control-yapstash t3-set docker-delegate '{"lineage":{"relationshipToParent":"fork","sideChat":true},"settledAt":null,"settledOverride":null}'`, then `control-yapstash t3-set docker-notes '{"lineage":{"relationshipToParent":"fork","sideChat":false,"parentThreadId":"docker-delegate"},"settledAt":null,"settledOverride":null}'`. Run `control-yapstash run -- logtrim sync`, then `control-yapstash run -- logtrim sync --report --delete providers-and-t3 --stays --only t3:docker`. All three stay because the ordinary fork is open.
- **Try deleting with the fork open.** Run `control-yapstash originals --label fork-before`, then `control-yapstash run --label open-fork --t3 -- logtrim sync --delete providers-and-t3 --only t3:docker`. Expect exit 0, zero deletions and no T3 delete command. Run `control-yapstash originals --label fork-after`. Both inventories must match.
- **Nested side chat.** Run `control-yapstash t3-set docker-notes '{"lineage":{"sideChat":true}}'`. Repeat the save and report. All three are now due because both children follow their parent's settlement. Run `control-yapstash originals --label before`.
- **Interrupt cleanup.** Run `control-yapstash run --label interrupted --t3 --fail opencode -- logtrim sync --delete providers-and-t3 --only t3:docker`. Expect exit 1, `thread.delete docker` and `opencode was told to fail`. Run `control-yapstash doctor`, then `control-yapstash originals --label paused`. All three Docker threads must say `deleted`, while `ses_docker` is still there.
- **Recover.** Run `control-yapstash run --label retry --t3 -- logtrim sync --delete providers-and-t3` without a filter. Expect exit 0 and no new T3 delete command. Run `control-yapstash originals --label after`. The Docker originals are gone and wallpaper stays. Run `control-yapstash run -- yapstash search docker --kind all`. Expect 4 messages in 3 deleted chats. Run the unrestricted delete again and expect 0 new deletions.

## Gotchas

- For exact deadlines, changing the wait, reopening after a preview and holds across a group, run the [deletion eligibility check](../../verify-logtrim-eligibility/SKILL.md).
- Check `delete-opencode-space` on the first unrestricted `--delete providers-and-t3`, even when T3 Code is closed. The seeded database has spare pages. Expect a smaller database in `originals` and no `snapshot/no-session-left/undo`. Bubblewrap hides any host OpenCode process.
- `Not deleted:` goes to stderr, and the exit code is 1 even if other chats were deleted.
- Run `.agents/skills/verify-logtrim-eligibility/check retention` to check the deadline with the Codex delegate still listed in ChatGPT. Expect no archive before the deadline, then `codex archive`, `thread.delete` and `codex delete` in that order. The sidebar can lag behind.
- Never put a `.logtrim-test` file in the home. It makes `logtrim` change the databases itself instead of asking the apps, so you wouldn't test the real path.
- `--only` and `--at-most` skip OpenCode maintenance. A selected chat can still have an OpenCode session deleted. Only `--only` skips guardian review cleanup. A family deferred by `--at-most` also waits for app archiving.
- Use [Save chats](save.md) to check that editing a Codex delegate's copy leaves the T3 messages intact.
