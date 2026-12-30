---
name: verify-logtrim-delete
description: Check that LogTrim saves messages before deleting originals, including crashes during saving, stops after T3 deletion, late writes, unreadable records and retries. Use after changes to saving, checking, deleting, reader cursors or archive commits. Use verify-t3-linked-cleanup for ownership and request ordering.
---

# Verify saving before deletion

LogTrim checks T3 messages against the archive before deleting a thread. Claude Code and Codex session IDs identify ordinary logs. Their contents do not supply searchable messages or control retention. OpenCode and Codex guardian reviews have separate checks.

## Verify session ownership

Run these checks from the repository root using invented homes only.

```sh
python3 -B .agents/skills/verify-logtrim-delete/reads.py
.agents/skills/verify-yapstash/control-yapstash check
cargo test -p logtrim
```

[reads.py](reads.py) uses the [yapstash controller](../verify-yapstash/SKILL.md) and Linux `strace`. It adds 512 messages of about 4 KiB to each of two eligible logs and one protected log. It counts bytes returned to LogTrim by reads of Claude Code and Codex JSONL files during save, repeat, preview and cleanup. This fixture should see zero Claude log bytes and less than 256 KiB of Codex reads per command, including header buffering. It fails on mapped logs. It excludes provider subprocesses, database traffic, compressed logs and filesystem metadata. These counts measure neither elapsed time nor physical disk reads.

Expect three deleted chats, five unchanged protected files and four Docker messages in three chats. Only the T3 text should be searchable. Run the [fork recipes](../verify-yapstash/features/save.md) with both matching and edited copies. In the Rust suite, check that changed file metadata during cleanup defers removal, that new children after T3 deletion stay, and that checked sessions can retry without changing the saved T3 text.

For [project exclusions](../../../docs/configuration.md#choose-which-providers-and-projects-to-include), also run `cargo test -p logtrim --bin logtrim -- claude_exclusions_distinguish a_damaged_codex_header excluded_claude_copy a_guardian_review_naming`. Check that ambiguous folders only require a bounded working directory lookup. A broken Codex header must protect its session while unrelated sessions remain eligible. A guardian parent ID alone must leave its review on the separate review schedule.

## Earlier checkpoint policy

The following model and interruption sweep describe the earlier policy at `407f151`. Run those historical checks only against that revision. They require identical log contents and preservation of provider-only writes. They cannot verify the current ownership policy. Use the commands above for this branch.

### Reproduce the earlier verification

```sh
.agents/skills/verify-logtrim-delete/check changed
.agents/skills/verify-logtrim-delete/check -v
.agents/skills/verify-t3-linked-cleanup/check
```

The first command compares the coverage table with the sync commit, including uncommitted edits to tracked files. Also look for new paths to deletion. Omit `-v` to hide the endpoints of expected late-write gaps.

Use Linux, Cargo, GCC, Bubblewrap with working user namespaces, Python 3.11+ at `/usr/bin/python3` and Java 21 on PATH or in JAVA. The [runner](check) checks the SHA-256 of TLC 1.7.4 in `target/` and downloads it on first use. It builds the two programs separately and uses temporary homes under `PROJECT_TMP` when set. Bubblewrap gives the sweep its own process list so a running OpenCode on the host cannot suppress compaction. Never run cleanup on a real home for verification.

## What a pass means

[DeletePath.tla](DeletePath.tla) models one due T3 thread, its Claude log, a second copy, an agent log and a possible new agent. Each has up to three messages. A reader can also flag an unreadable record after its first message. `Unreadable` represents that pair. The reader returns one visible message and a warning. The safety rule still counts the hidden words.

TLC explores repeated stops and retries without a limit on runs. It allows different read and commit orders. The thread and its log commit together. Each agent commits separately. A stop discards unfinished reads. A power cut retains durable archive commits. The model assumes SQLite transactions are atomic, the disk honors syncs and sealed chats remain intact. It abstracts the SQL, merging, deduplication and recovery of deletion markers. The sweep exercises those operations in the binaries.

The quiet runs require durable T3 text and provider checkpoints at deletion (`DeleteOnlyWithDurableCoverage`). The model counts provider positions, so it cannot prove that provider text is readable. After T3 deletion, a retry must reject changed positions (`FrozenCheckpoints`). Two Claude copies with distinct tails must never replace one another (`NoConflictingTails`). The length-only control also bypasses the freeze for the surviving copy to expose the original conflict. A conflict stops this group in the model. The program can continue with unrelated chats. With writes allowed throughout, `LastCheckNoticesEverything` protects messages present when the final check of the thread or group of logs begins. This narrower run excludes duplicate logs and new agents. The controls in `RUNS` must produce the named counterexamples, including one that reaches deletion. Use PStack Statechart on the spec and [config](DeletePath.cfg) to inspect shortest paths. Apply the overrides and invariant from the relevant run in a scratch config. A large passing model produces a report without a diagram.

[sweep.py](sweep.py) uses a fresh invented home for each run. It checks that standalone Claude and Codex logs stay, then proves the T3-owned versions actually delete. It kills LogTrim immediately after T3 deletes the thread and checks that the archive has `checked_at` but no `gone_at`. These interrupted homes supply the provider-only retries. The check also injects an unknown Claude record before saving and after T3 deletion. A second cleanup must keep the unreadable log.

The `interrupted_request` replay adds a long interrupted Claude request, a complete repeat, a second distinct request, a frame link and independent user and tool records. It checks a clean run and two stops after T3 deletion. A retry must finish if the log is unchanged and yapstash must still read the user message. If new unreadable words arrive, the retry must leave the log intact. The sweep repeats those stops with a list of result blocks, a saved fragment sharing a line with a complete record, and repeated copies of the second request in both text formats. The fixture puts the user message and a recap notification in T3. The recap must also remain readable with `yapstash read --who injected`. Check human and assistant messages with the default filter. Text found only in a recognized outbound request is intentionally excluded. The same request with another session ID must keep the family.

[pause.c](pause.c) intercepts selected file, SQLite, socket and subprocess calls in LogTrim. It fixes randomness for reproducible traces and leaves real syncs enabled. Each write run attempts one change before one intercepted call. A locked database or absent original can prevent a write. The first T3 database open belongs to saving. The second starts the cleanup lookup in these fixtures. A write immediately before that call must survive.

On the first save into an empty archive, the sweep kills LogTrim before each sync of the SQLite write-ahead log during saving. It opens a copy of each interrupted archive and requires at least one stop between the T3 conversation commit and the agent commit. It then appends a message and retries on the untouched archive.

For an existing archive, each stop run adds a message, kills LogTrim at one call, tries another append if the original survives, then repeats cleanup past the wait. Stops also cover individual writes to the archive's SQLite write-ahead log. While T3 survives, the fixture also writes the messages there. A clean retry must remove the originals and return the T3 text through `yapstash read --json`. If a provider changes after T3 deletion, the retry must report the change, preserve the remaining originals and return the earlier T3 text. The child case requires a separate Codex child delete before its parent even without a spawn edge.

## Interpret failures

- `BREAK` means a safety rule failed. Check whether the text is absent from ordinary reads or still present in an original. A missing expected failure prints `CHANGED`.
- `outside` counts calls where an injected message was lost during cleanup. `LONGER` fails the check if this exceeds the reviewed limit. These are call counts, not durations or probabilities.
- `RETRY` reports a real nonzero exit after a stop during maintenance. The sweep still requires the originals to be gone and all expected messages readable. The runner fails after reporting these errors. Other unexpected command errors fail the sweep immediately.
- A mismatch during a write can cause LogTrim to refuse deletion with exit 1. The sweep accepts only the named mismatches or a nonempty directory from a new agent, and requires the injected text to survive.
- A missing trace point, a failed baseline deletion or a missing write means the experiment needs investigation. Check `cleanup_start`, `after_t3`, and the actual calls first.

### Two Claude logs, different last messages

1. Give a T3 conversation two Claude logs. Only the longer log has a third message. Put that message in T3 before either deletion. The initial comparison accepts the shorter subset.
2. Stop between the two file removals. The third message is readable from the archive. A retry with the two-line file alone refuses the shorter log.
3. Append a different third message to the surviving log while LogTrim is stopped. On retry, `logs::find` selects that file. The saved prefix no longer matches, so the reader starts again.
4. `extends_log` compares the saved prefix with the surviving bytes. The disagreement must stop checkpoint replacement and deletion. Repeat the retry to check that a forced reread keeps the same protection.

`interrupted_copies` starts with a live owner and also tests a retry after T3 deletion. It puts the longer log first in each home's project directory order and stops at the actual removal of the second path. It checks the final trace entry and both files before retrying. The general sweep still interrupts every numbered step. The two-log comparison and separate removals date to `ff2da05`. The truncation guard added by `580fd00` only caught a shorter file. At `9c78cc4`, a different third message could replace the current revision, leaving the earlier message accessible only through `Reader::capture`. The `saved history` control restores the length-only decision in the model.

### Maintenance retries

SQLite can leave a rollback journal if LogTrim stops while updating the ChatGPT app list in `compare_app_list` (`6dc0b6e`) or changing journal mode before OpenCode compaction (`9b15e33`). A read-only connection cannot roll it back. Check `recover_journals` before cleanup and both `delete::tests` cases. The sweep uses a sample database for OpenCode. The Rust tests exercise recovery without the sample flag in temporary homes. Every retry must succeed.

## Where live writes can be lost

The app can receive a new message after the last read and before it acts on a delete request. Claude also deletes secondary copies that only the initial check compared. Agents created after listing can disappear with the parent folder or a native Codex cascade. The wait after settlement reduces exposure but cannot prevent these races.

In `383681d`, the standalone deletion policy changed. An app archive date or completed command used to suffice. Now cleanup requires a finished T3 owner, as tested by `standalone_chats_stay_regardless_of_app_archive_state` and `standalone_codex_exec_stays_after_retention`. A checked, deleted T3 thread can still supply the saved finish for retry. See the linked check for historical attempts, uncertain owners, side chats and readiness between requests.

Compared with `4735bd2`, the second Claude copy of a live T3 chat has one extra exposed call. The newer-format check in `995ee58` lists the T3 data directory during the final thread read. The sweep allows that specific listing in addition to the original 110 calls. The new Claude agent limit on retry fell from 79 to 78.

## Maintain the check

Update each affected action and fixture. Keep separate commits and separate delete requests interruptible. Add a deliberate failure for each new guard. In an isolated copy, drop `news.unknown.is_empty()` from `is_unchanged`. The late unreadable-record case must fail. Restore the guard and rerun both checks before advancing the sync commit. Never widen the quiet period or raise a limit to hide a failure.

## Coverage

Sync commit: `e210faf`

This formal baseline predates T3-only archiving. The sweep also ran against `a8288bb`. For replacement while a thread is live, run [archive integrity](../verify-archive-integrity/SKILL.md). The sweep checks the last saved T3 text after removal and treats provider logs as cleanup evidence.

The model abstracts provider archiving. The sweep uses an already archived Claude record and command-line Codex logs. The Rust tests exercise the archive step itself, including a moved Codex log, an unconfirmed archive, a new message and a reopened thread. The eligibility replays check the order of provider archiving and deletion against a simulated T3 server.

The model counts ordinary messages and treats unresolved records as unreadable. It excludes recognized outbound requests, even when they contain unique text. The Rust and CLI tests check which case applies, including a second request with its own evidence. A thread deleted between discovery and reading stops the save. The last check also compares token totals, which are outside the message model.

| File | What to compare |
|---|---|
| `crates/logtrim/src/save.rs` | `run_with_priority`, `read_threads`, `conversations`, `save`, `find_gone` and the model's save steps |
| `crates/logtrim/src/clean.rs` | `Clean::new`, `check_chat`, `plan`, `archive`, `recheck`, `clean`, `delete`, `is_unchanged`, `codex_children_before_parents` and `deletion_order` |
| `crates/logtrim/src/delete.rs` | Cascade prediction, file enumeration, native deletion, folder removal and `compare_app_list` |
| `crates/logtrim/src/t3_server.rs` | `delete_thread` and the interruption after its response |
| `crates/logtrim/src/finished.rs` | `threads`, `finished_at`, `recheck` and T3 ownership |
| `crates/logtrim/src/compact.rs` | OpenCode journal mode and compaction after deletion |
| `crates/logtrim/src/selection.rs` | Which originals can be selected for deletion |
| `crates/extract/src/link.rs` | Provider record identities for verification |
| `crates/store/src/reader.rs` | Reading the saved transcript |
| `crates/store/src/body.rs` | Message order and block validation |
| `crates/store/src/redact.rs` | Which text survives redaction |
| `crates/logtrim/src/main.rs` | Command order and failure reporting |
| `crates/store/src/index.rs` | Index changes inside the transcript transaction and rollback on write failure |
| `crates/store/src/writer.rs` | `save_changes`, `mark_checked`, `mark_gone` and `synchronous=FULL` |
| `crates/extract/src/lib.rs` | `extends_log`, provider checkpoints, forced rereads, `read_for_check` and unreadable records |
| `crates/extract/src/unknown.rs` | Which unfamiliar words cause a hold |
| `crates/extract/src/logs.rs` | File listing and incremental reads |
| `crates/extract/src/database.rs` | Database snapshots, read-only opens and incremental reads |
| `crates/extract/src/claude.rs` | Claude logs, copies and agents |
| `crates/extract/src/claude_records.rs` | Request, call and metadata checks before resolving a format warning |
| `crates/extract/src/unique.rs` | Reject duplicate JSON keys in Claude evidence |
| `crates/logtrim/src/claude_replay_tests.rs` | Request-only exclusions, ordinary messages and retry after thread deletion |
| `crates/extract/tests/claude_records.rs` | Session boundaries, outbound requests, changes and unknown records |
| `.agents/skills/verify-logtrim-delete/sweep.py` | Real interruptions, controls and retries |
| `.agents/skills/verify-logtrim-delete/pause.c` | Numbered interruptions and stopping at a specific file removal |
| `crates/extract/src/claude_repeat.rs` | Exact prefix, unique complete retry, recognized records for other requests and ordinary evidence for each block |
| `crates/extract/src/claude_replay.rs` | Empty header, request shape ID, unique Claude tool result and saved T3 call identity |
| `crates/extract/src/claude_replay_tests.rs` | Changed metadata, duplicate IDs, extra text and missing evidence |
| `crates/extract/src/codex.rs` | Codex logs and parent IDs |
| `crates/extract/src/codex_history.rs` | Shared prefixes, rollback replay and unreadable records across history |
| `crates/extract/src/t3.rs` | T3 words, sessions and version checks |
| `crates/extract/src/opencode.rs` | OpenCode messages, parts and undo |
| `.agents/skills/verify-yapstash/world.py` | Invented homes and T3 server |

## Limits

The sweep samples one injection per baseline call. It uses stand-ins for T3 and provider commands. It does not cut power, test remote service failures, or prove retention dates. The model covers appends and conflicting copies. Rust tests cover rewrites, recorded edits, rollbacks and OpenCode fallback. For complete files, the fast path assumes Linux device, inode, size and settled modification and change times reliably identify an unchanged file. Otherwise the reader checks the full consumed prefix. The model assumes correct extraction, redaction and matching of saved references.

The guarantee excludes intentionally omitted material, redacted secrets, discarded Claude branches and Codex guardian reviews. It does not cover undetected format changes, partial lines, Antigravity, compacted or mixed-schema OpenCode sessions, or shared Codex history in the interruption sweep. The linked check covers selected shared-history cases separately.
