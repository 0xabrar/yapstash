---
name: verify-archive-integrity
description: Verify the latest visible T3 transcript, changed provider logs and recovery in yapstash. Use after changing replacement, rollback, provider linking, deduplication or recovery. Runs a bounded TLA+ policy and real CLI journeys in isolated homes.
---

# Verify archive integrity

After removal from T3, yapstash should return the last successfully saved T3 view. A later sync can replace earlier text while the thread is live. Two prompts with identical words must remain distinct. A provider can keep older or extra text, but only T3 supplies the transcript.

This rule has a cost. If T3 drops a message before the last live sync, even a surviving provider copy cannot restore it through search. The backup case demonstrates this with two copies of the first save.

## Launch

From the checkout root on Linux, run the complete check.

```sh
.agents/skills/verify-archive-integrity/check
```

Use Git, the repo's Rust toolchain, Python 3.9+, Bubblewrap with private user namespaces and loopback, and Java 17 or 21 on PATH or set JAVA to its executable. The first model run downloads TLC 1.7.4 from its GitHub release if missing and verifies the pinned digest in `target/` on every run. Allow local sockets for TLC. The build may need Cargo dependencies on first use.

The runner prints `Archive evidence` and a directory. After the model and writer test, each CLI case uses [control-yapstash](../verify-yapstash/SKILL.md) to build the checkout, create a new home and seed nine invented chats. Look for `ready`, passing doctor checks, no archive yet and a successful first sync in each transcript. Parallel runs share the locked build cache and use different homes and namespaces. Cleanup is automatic.

## Doctor

The runner executes the controller's read-only doctor before each CLI case. Check the run ID, home, source match, versions, provider stand-ins and config. To diagnose setup in a fresh instance, use the exact ID printed by launch for both remaining commands.

```sh
.agents/skills/verify-yapstash/control-yapstash launch
.agents/skills/verify-yapstash/control-yapstash doctor --run ID
.agents/skills/verify-yapstash/control-yapstash cleanup --run ID
```

If isolation fails, stop the case. Never point the commands at a personal home, real server or installed database.

## Drive

Use the [feature map](features/README.md) for single cases. The runner disables app archiving and OpenCode compaction. LogTrim writes the archive. yapstash searches exact text and ranked words with `--kind all` and reads each exact reference. Only the paired case requests deletion through the T3 stand-in. Other cases edit invented inputs to simulate upstream changes.

Run `.agents/skills/verify-archive-integrity/check model` for [Archive.tla](Archive.tla) and its [configuration](Archive.cfg). The model takes a snapshot at read time, allows more app changes before commit and discards pending work on a crash. `original` and `repeat` have identical words, `report` can disappear or be replaced by `edited_report`, and `provider_only` exists only in a provider log.

`Readable` requires all committed T3 occurrences. `ExactlyOnce` rejects duplicate references. `Current` rejects stale or extra entries. Eight broken policies must fail. They copy provider text, trust equal counts, mix reads, merge by text, count copies twice, tear a save, skip a save or retain old text.

## Evidence

The runner and controller both use `PROJECT_TMP`, then `TMPDIR`, then `/tmp`. Keep the printed evidence directory. Inspect `summary.txt`, `model/*.txt` for TLC traces, `crash/crash.txt` for the store test and `CASE/steps.txt` for each CLI run. The latter includes launch output and errors, the controller evidence path, doctor, fixture changes, inventories, commands, exit codes, search and read JSON, and database checks. The controller also records the server requests for cleanup.

Exit 0 requires every selected case to pass. Exit 1 means the transcript or search results disagreed with the expected T3 view. Exit 2 means a required check or precondition failed and takes priority if both kinds of failure occur. Look for `MISMATCH` in the case transcript. A complete page can still report `unreadable_records` or `missing_parts`. Either makes the result inconclusive. A live T3 thread is hidden by design. Compare branches only after LogTrim records its removal. Old bytes in SQLite alone do not establish readability.

### Limits

The CLI examples exercise the same decisions as the model by hand-written scenarios. TLC does not execute Rust. The model assumes stable occurrence identities. It abstracts message order, the word index and changes to provider logs. The CLI checks those separately. The fixtures simulate source changes without predicting what a particular provider release does. They cover recognized messages after redaction, excluding raw tool output, previously unseen formats, physical disk failure and indefinite retention of every edited version. They test retrieval through the CLI, independent of MCP.

The writer test covers process interruption during append. The provider switches and T3 changes occur between commands. For the final deletion race, see [save before delete](../verify-logtrim-delete/SKILL.md). No writer may add to an original between its final successful comparison and removal. See [eligibility](../verify-logtrim-eligibility/SKILL.md) and [linked cleanup](../verify-t3-linked-cleanup/SKILL.md) for when cleanup is allowed.

## Cleanup

Each CLI case runs cleanup in a finally block and checks that its run directory vanished and evidence survived. After a forced stop, use the same temporary root and the cleanup command above with only the ID in the interrupted transcript. Preserve evidence and the build cache. TLC works in disposable subdirectories.

## Helpers

The executable [check](check) accepts no argument or `all` for the suite, or one case from the map. Use `.agents/skills/verify-archive-integrity/check --help` to list them.

## Keep current

Examined at `a8288bb`. The `claude` and `codex` cases follow the log handling from `6f98c45`. Review [the sync decision](../../../crates/logtrim/src/save.rs), [transaction and replacement](../../../crates/store/src/writer.rs), [OpenCode fallback](../../../crates/extract/src/opencode.rs), [T3 conversational items](../../../crates/extract/src/t3.rs) and [read semantics](../../../crates/yapstash/README.md) when revising the model or fixtures. Report any failing journey alongside the baseline revision.
