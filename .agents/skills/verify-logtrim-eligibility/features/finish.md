# Finish or reopen a chat

A new finish starts a new wait. The last use shown on an automatically settled chat can predate its actual settlement.

## Sub-features

- `reopen` resets the wait after reopening.
- `automatic` counts from T3's accepted auto-settlement.
- `archive` checks archive, undo and a fresh archive.
- `imported` protects an unvisited settled import.

## How to get to it (user POV)

Settle, reopen, archive or visit a thread in T3 Code, or let T3 settle it. Preview with `logtrim sync --report --delete providers-and-t3 --stays` and run `logtrim sync --delete providers-and-t3`.

## Driving it with check

Preconditions: The sandbox represents the T3 changes in its invented records. The wait is seven days.

- **Reopen.** Run `.agents/skills/verify-logtrim-eligibility/check reopen`. The preview says the group is due. Reopening before the delete command must protect all three chats, even without an intervening sync. If the settlement and reopening timestamps tie, the group must still stay. A later settlement starts a new seven-day wait.
- **Remove a reopened thread from T3.** Run `cargo test -p logtrim --test e2_change a_reopened_thread_protects_its_log_after_removal_from_t3`. A reopening saved at or after settlement or with an unreadable date must protect the Claude log even after the thread disappears. An earlier reopening allows cleanup at the deadline. The saved message must survive in every case.
- **Remove between syncs or share a log.** Run `cargo test -p logtrim --test e2_change -- a_reopening_in_t3s every_thread_sharing`. A reopening in T3's deletion record cancels a stale settlement. When two threads share a Claude log, one saved reopening protects it even after T3 erases both rows.
- **Automatic finish.** Run `.agents/skills/verify-logtrim-eligibility/check automatic`. The accepted command comes four days after the displayed date. Expect a hold until day eleven.
- **Archive.** Run `.agents/skills/verify-logtrim-eligibility/check archive`. After undoing the archive the visible pin protects the chat. Clear that pin and confirm the chat stays because it is open. Archiving again starts a new wait.
- **Visit an import.** Run `.agents/skills/verify-logtrim-eligibility/check imported`. An old settled import stays until the first visit. It qualifies immediately after the visit at the original deadline.

## Gotchas

These cases supply the resulting T3 state directly. They do not exercise the T3 UI. A T3 archive is different from archiving a standalone provider session.
