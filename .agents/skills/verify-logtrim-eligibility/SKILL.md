---
name: verify-logtrim-eligibility
description: Check when LogTrim's sync CLI may delete T3 chats. Use after changes to retention settings, settlement, reopening, archives, imports, activity timestamps, linked deadlines or holds. Model-check the clock and compare previews with real deletions in throwaway homes.
---

# Verify LogTrim deletion eligibility

A chat must stay until every linked chat is finished, the full configured wait has passed since the latest finish or message, and all holds have cleared. At that instant an otherwise safe group should qualify. This check tests both sides of the deadline.

## Launch

From the repository root on Linux, run the whole check with the project's Rust toolchain, Git, Python 3.9+, Bubblewrap with user namespaces and Java 17 or 21 on PATH (or set JAVA to the executable).

```sh
.agents/skills/verify-logtrim-eligibility/check
```

The model runs first. Each CLI case uses [control-yapstash](../verify-yapstash/SKILL.md) to build the checkout and launch a fresh home. The controller prints `ready` into the case transcript after seeding nine invented chats and no archive. Doctor checks the build, then the first `logtrim sync` creates the archive. Each sandbox has its own ID, files, process list and loopback. Parallel runs share only the locked build cache. Never pass a personal home or database.

## Doctor

Each case runs the controller's read-only doctor before changing its fixtures. Look in the printed evidence folder's `steps.txt` for the source check, both binary versions, the three provider stand-ins and valid settings. Any failure stops the case. To diagnose a separate fresh run, run these commands, replacing ID with the exact ID printed by launch.

```sh
.agents/skills/verify-yapstash/control-yapstash launch
.agents/skills/verify-yapstash/control-yapstash doctor --run ID
.agents/skills/verify-yapstash/control-yapstash cleanup --run ID
```

## Drive

Use the [feature map](features/README.md) to select a single case. Each one records a save, `logtrim sync --report --delete providers-and-t3 --stays` and `logtrim sync --delete providers-and-t3` at each checkpoint. Both decisions use the same explicit UTC time. Provider archiving is enabled. The invented ChatGPT sidebar keeps listing the Codex delegate. Held chats must stay unarchived. When due, the Codex archive must precede the T3 request and the Codex deletion must follow it. The fixture disables OpenCode compaction. No installed settings change.

Run `.agents/skills/verify-logtrim-eligibility/check model` for the [clock model](Eligibility.tla) alone. The runner downloads TLC 1.7.4 on first use, verifies its SHA-256 digest and caches it in `target/`. It verifies the cached jar before use. Each run gives Java a private temporary directory.

## Evidence

The runner prints a model directory and one evidence directory per CLI case. The controller keeps transcripts under `verify-yapstash-UID-HASH/evidence/RUN` in PROJECT_TMP, TMPDIR or /tmp. Model logs are in a separate `eligibility-*` folder. Keep the paths and report the failed command and expected decision for any incomplete journey.

- Check `steps.txt` for the setup, settings, dates and doctor. Each numbered transcript includes the command or inventory. CLI transcripts include output, errors, exit code and any requests to provider commands and T3.
- A preview must leave the archive and originals unchanged. A hold must name the reason, send no deletion request and leave the inventory unchanged. At the deadline exactly one T3 request must remove the three Docker chats. Compare files, hashes, T3 rows and provider sessions. Require all three chats in a separate `yapstash search docker --kind all`.
- The [configuration](Eligibility.cfg) checks `NeverEarly` and `RecognizeDue`. TLC compares decisions computed from dates with an independent count of whole seconds since a finish or message. It explores a parent and delegate, seconds 0 through 3, waits of one or two seconds, changing holds, reopening, repeated settlement, auto-settlement and new messages. A correct run must pass. Seven altered decisions must each violate the expected invariant, including one that treats open chats as finished. Inspect their shortest traces in the model logs.

### Limits

The model checks a decision at each state. It abstracts the reason for a hold and treats an explicit archive as a finish. The CLI checks real parsing and millisecond boundaries on selected examples. T3 rows and settings supply inputs only. The controller substitutes T3's server and provider commands, so these tests cannot establish what a live provider writes or accepts. They assume stable originals during cleanup and exclude separate Codex guardian review retention.

Use [linked cleanup](../verify-t3-linked-cleanup/SKILL.md) for ownership, side-chat inheritance, request order and changes between requests. Use [save before delete](../verify-logtrim-delete/SKILL.md) for durability, unreadable records and interruptions. Neither a passing clock nor matching reads establish that every possible provider record was extracted.

## Cleanup

Each CLI case runs cleanup in a finally block, then checks that the run directory disappeared and the proof survived. On a forced interruption, use the cleanup command above with only the interrupted run's ID. The model removes its working directory. Leave evidence and the shared build cache in place.

## Helpers

The executable `check` takes no argument for all checks, `model` for TLC or one feature case from the map. It calls the existing controller with an explicit run ID.

## Keep current

Reviewed against `a8288bb`. The clock models activity as a timestamp. The CLI checks that T3 messages restart the wait and Claude-only messages leave the T3 deadline unchanged. The CLI replays check that provider archiving follows it even with a stale sidebar. The Claude request and copy checks can hold an otherwise eligible group. They leave the deadline calculation unchanged. Compare changes to [settings and CLI overrides](../../../crates/logtrim/src/main.rs), [finish dates and holds](../../../crates/logtrim/src/finished.rs), [retention and group checks](../../../crates/logtrim/src/clean.rs) and [T3 extraction](../../../crates/extract/src/t3.rs) with the model and feature cases. Keep the clock independent of the date calculation. Add a failing control for a new modeled rule and run all cases before updating this reference.
