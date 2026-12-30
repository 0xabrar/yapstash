---
name: verify-t3-linked-cleanup
description: Model-check LogTrim's T3 Code deletion requests and exercise the Rust planner against invented linked chats. Use after changes to T3 parent links, side chats, delegates, forks, provider session ownership, retention, cascade prediction or restart handling. Use verify-logtrim-delete separately for saving before deletion.
---

# Verify linked T3 Code cleanup

LogTrim must wait while any linked chat is held. Once the group is ready, a T3 Code delete can take attached side chats and delegates with it. An ordinary fork needs a separate request. A wrong prediction can lose a chat the user still needs.

## Run from the repository root

```sh
.agents/skills/verify-t3-linked-cleanup/check changed
.agents/skills/verify-t3-linked-cleanup/check
```

The first command lists covered files changed since the review, including uncommitted edits. Empty output means no changes. Run the second command even for a new deletion path outside the table.

Use Linux, Python 3.9+ at `/usr/bin/python3`, Java 17 or 21 on PATH or an executable in JAVA, and the project's Rust toolchain. The [runner](check) checks the SHA-256 of TLC 1.7.4 in `target/` and downloads it on first use. Cargo uses the workspace lockfile. The [CLI replay](replay.py) needs Bubblewrap and working user namespaces as described in [verify-yapstash](../verify-yapstash/SKILL.md). It removes only its invented homes and prints the evidence paths. Never run cleanup on real chats to test a change.

## Read the result

A pass requires two clean TLC runs, ten deliberate failures that trigger their own rules, 21 passing Rust tests and four successful CLI replays. A missing test or tool failure is inconclusive.

Use pstack's `/statechart` to read every TLC result. Open [LinkedCleanup.tla](LinkedCleanup.tla) and [LinkedCleanup.cfg](LinkedCleanup.cfg). For a deliberate failure, set `Broken` in a scratch copy of the config to the name after `Detected`. Read the shortest path and compare it to the Rust case or the T3 behavior below.

- `WaitForGroup` catches both a plan that ignores a held fork and a later request that skips the readiness check. With `skipRecheck`, T3 removes the parent, the fork becomes held and the next request still deletes it.
- `AttachedStayTogether` catches a parent deletion that leaves the attached delegate behind.
- `ForkNeedsRequest` catches a parent deletion that also removes an ordinary fork.
- `ForkKeepsHistory` catches T3 purging the source of a live fork.

For [SessionHistory.tla](SessionHistory.tla) and [its config](SessionHistory.cfg), a session can start outside T3 and acquire its first T3 owner through import. It can also start with a T3 owner. T3 can replace it and a second, eligible thread can import the old session. The model allows an earlier sync, a default or custom instance, a missing ID or a driver conflict. Saving and rechecking succeed. For providers, `saved` means the cleanup checkpoint exists. One cleanup step represents the result of an uninterrupted pass. Ownership is fixed during that pass. The model covers the earlier session only. It does not prove the SQL, provider behavior or changes that race cleanup.

- `KeepStandalone` catches a cleanup that trusts an app archive or a finished command even when there is no T3 owner. The model treats every standalone session as potentially eligible under the old rules. The Rust cases cover both triggers and a previously stored archive date.
- `KeepOpenHistory` catches a missed owner when the import qualifies and the original thread is open.
- `CleanKnownHistory` catches a stranded original when the sole owner is due and the ID is known.
- `KeepUncertainHistory` catches cleanup that ignores a missing ID. Conflicting drivers must also hold.
- `VerifiedFirst` catches cleanup that skips saving or checking the original.

On a T3 upgrade, compare the provider and attempt upserts in `ProjectionStore.ts`, the start and `writeBeforeStart` paths in `ProviderTurnStartService.ts`, and `runSignalTurnItem` in `IdAllocator.ts`. The Rust missing-ID tests cover a started attempt, sign-out after changing provider, rejected compactions and a completed background compaction. A real turn ID or inconsistent signal must still block cleanup. For driver resolution and incremental reads, also run `cargo test -p extract --lib historical_attempt`.

If a Rust check fails, reproduce the printed case with the named test and inspect the preview, requests, remaining originals and saved messages. If only TLC fails, replay the sequence in an invented home. Fix the model only if the application cannot take the reported steps. Never weaken a rule or remove a failing case to get a pass.

## Bounds and assumptions

The model fixes one main thread, one side chat from a main run, one delegate attached to the side chat and one ordinary fork of a side-chat run. Any live chat can block cleanup. A side chat inherits settlement but can still be pinned or recently active. The model allows either request order, any number of interruptions, and changed eligibility between requests or runs. It treats each final readiness check and the corresponding deletion as one step. It assumes quiet messages and stable links. Changes during a request are outside this guarantee.

T3 Code 0.1.17 seeds direct live side chats from fork transfers and follows attached descendants within the root. Its purge query retains the source chain of a live run fork. The model represents that retention as `ForkHistory`. The command does not run T3 or verify provider resumption. On a T3 upgrade, check `liveSideChatIds`, `liveDeletionCascadeIds`, `listLiveNestedThreads`, and `purgeableThreads` in that build before relying on this contract.

The Rust checks enumerate 280 four-thread forests. Each thread is new or attaches to any earlier thread as a side chat, delegate or fork. They compare all 1,120 delete targets with an independent walk up consistent parent links. This includes shapes the UI may prevent. The TLA+ model assumes the deletion rules. Separate Rust cases check conflicting transfers, ordinary fork transfers and a missing transfer column against the SQL.

The cleanup matrix checks 96 cases with a main chat, its side chat and a new thread, delegate or fork. Main and third can be open, pinned, one millisecond short of the wait or exactly due. The side can be pinned or free. A separate test stops after the main delete and retries twice with the surviving fork reopened or still due. These tests check the archive's saved entries, not T3's rendered history. They do not cover concurrent writes, all malformed graphs or arbitrary database sizes.

Two Rust cases cover provider logs beyond the model. One stops before a Codex subagent deletion, pins the child for one retry, then unpins it and checks the surviving T3 transcript and provider cleanup. The other keeps a T3 fork with its standalone Codex base until the base also has an eligible T3 owner.

The history replay checks both earlier and current sessions in Claude Code, Codex and OpenCode. It checks that a second claimant cannot delete an open thread's original, then reads both attempts through each removed T3 thread ID in MCP. The fixture records both attempts in T3. The other replays cover a conflicting transfer, a fork pinned during deletion, and a failed provider deletion followed by a retry. The CLI programs are real. T3 Code and provider commands are stand-ins.

## Keep the checks current

Sync commit: `e210faf`

This formal baseline predates T3-only archiving. The replays also ran against `a8288bb`. The history replay checks both attempts recorded in T3 and the removal of their provider originals separately. It cannot prove recovery of text unique to a provider.

LogTrim verifies the entire linked group before archiving Claude and Codex chats. It checks eligibility again before the first T3 request. The model assumes stable links and omits the provider archive step. The Rust tests cover a provider archive failure and a reopening during that step. The eligibility replays check request order with a stale ChatGPT sidebar.

A conflicting session owner or unreadable T3 record holds the group. LogTrim checks file metadata during cleanup. Provider-only messages and copied text do not affect readiness. Check shared Codex history separately from self-contained forks.

| File | Compare with the model |
|---|---|
| `crates/extract/src/t3.rs` | Parent links, `T3_ATTEMPTS`, `PROVIDERS` and `sessions` |
| `crates/extract/src/t3_tests.rs` | Provider lookup, changed driver evidence and fallback cases |
| `crates/logtrim/src/finished.rs` | `threads` finds session owners and missing IDs. `effective`, `finished_at` and `recheck` supply readiness |
| `crates/logtrim/src/clean.rs` | `families`, `eligible`, `plan`, `clean`, and `delete` govern requests and retries |
| `crates/logtrim/src/delete.rs` | `THREAD_AND_DELEGATES`, `existing`, and `T3::ask_t3` predict and send the deletion |
| `crates/logtrim/src/t3_server.rs` | `delete_thread` sends one request |
| `crates/logtrim/src/clean_tests.rs` | `World` and `around` provide the sample home and interruption |
| `crates/logtrim/src/linked_tests.rs` | Graph enumeration, readiness matrix and restart |
| `crates/logtrim/src/side_tests.rs` | Conflicting transfer and ordinary fork regressions |
| `.agents/skills/verify-yapstash/world.py` | Invented T3 records and the server's deletion response |
| `.agents/skills/verify-yapstash/control-yapstash` | Isolated launches, failure injection and MCP checks |

After a relevant change, compare the steps with the code, update the model and Rust cases together, then rerun. In an isolated scratch copy, remove the direct transfer term from `THREAD_AND_DELEGATES`. The conflicting-parent test must fail. Restore the term and require a pass. Move the sync commit only after checking the correspondence. Use pstack's `/maintain-formal-verification-skill` if the coverage has drifted.
