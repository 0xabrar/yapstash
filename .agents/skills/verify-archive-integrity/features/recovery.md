# Recover a saved chat after interruption

An interrupted save must leave a complete committed transcript.

## Sub-features

Keep the last committed messages after a process dies. Check crashes, retries and changing inputs against the preservation rule.

## How to get to it (user POV)

A sync stops unexpectedly. When the archive reopens, earlier completed saves should still be readable. A later sync can resume and add messages.

## Driving it with check

Preconditions: Use the toolchain and Java version in the [skill](../SKILL.md).

```sh
.agents/skills/verify-archive-integrity/check crash
.agents/skills/verify-archive-integrity/check model
```

The crash case runs the exact Rust store test `a_killed_save_is_all_or_nothing`. Across twelve restarts it observes a completed commit, kills its own appending child and checks the saved position and entries on reopening. Require one test passed in `crash/crash.txt`.

The model must exhaust the reference state space and detect all eight altered policies. In `model/provider.txt`, look for the provider-only P in a committed view. In `model/count.txt`, a same-size replacement leaves stale text. Compare with the [T3 cases](t3.md) for actual search results.

## Gotchas

The killed writer checks the store directly. It does not query the word index after a crash. It does not interrupt a provider parser or reproduce a power cut. The model explores interleavings within its bounds. The CLI cases vary the input between completed syncs. Use the separate [deletion sweep](../../verify-logtrim-delete/SKILL.md) for interruptions between file removals.
