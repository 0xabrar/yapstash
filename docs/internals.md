# How yapstash works inside

This page is for people who want to know exactly what yapstash does, or who want to change it. Read [How yapstash works](how-it-works.md) first.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="images/parts-dark.svg">
    <img src="images/parts-light.svg" width="100%" alt="logtrim takes the messages from T3 Code threads and the session IDs from agent logs. It saves the messages in chats.db, and deletes the threads and logs. The yapstash program searches and reads chats.db.">
  </picture>
</p>

`logtrim` is the only program that can write to the database. `yapstash` is built without the code for writing, so a search can never change a saved chat.

An **original** is a thread in T3 Code, a log from Claude Code or Codex, or a session in OpenCode.

## How each original is read

| App | What `logtrim` reads |
|---|---|
| T3 Code | The messages that are new or changed since the last run, and the thread's title, branch, and pull request links |
| Claude Code | The session ID in the file path, the parent in a subagent's metadata, and copied records when checking a fork |
| Codex | The file name, the first record, and Codex's own database |
| OpenCode | The messages, only to check that they haven't changed since the last run |

For logs that T3 Code names directly, `logtrim` checks session ownership without comparing messages. A damaged line in a Claude Code or Codex log doesn't stop that deletion. **Any text that exists only in a deleted log is lost.**

Claude Code writes `/work/app/ios` and `/work/app-ios` as the same folder name, `-work-app-ios`. If you exclude `/work/app`, `logtrim` looks for the working directory in the first 64 KiB of the log to tell them apart. If it can't, it doesn't save or delete that chat.

### How a log is matched to its thread

T3 Code records the ID of each provider session that a thread uses. `logtrim` looks for the original with that ID:

| Provider | Where the session ID is |
|---|---|
| Claude Code | The name of the log, `SESSION.jsonl` |
| Codex | The end of the log's name, `rollout-DATE-SESSION.jsonl` |
| OpenCode | The session's row in `opencode.db` |

A subagent has its own log, and T3 Code may not record its ID. `logtrim` then follows the link to the parent. For Claude Code, the parent's session ID is in the path of the subagent's log. For Codex, the parent is in the log's first record or in the `thread_spawn_edges` table of Codex's database.

Claude Code can also copy a session into a new log that T3 Code doesn't list. For a fork marked `t3-code`, `logtrim` uses each record's `forkedFrom` session and message IDs to find the original in a log T3 Code owns. It compares the records in order, allowing Claude to change session and message references. Matching text alone never establishes ownership.

Only a complete, verified copy can go with its parent. Both files must be unique, uncompressed and in the same project. A missing parent, extra message, incomplete record, custom title, side folder or Claude app record keeps the fork on disk. The check runs again on each cleanup. No link is saved in the archive.

### How a T3 Code thread keeps its earlier logs

A thread can use several provider sessions, for example after you switch providers and back. T3 Code has two records of them, and `logtrim` reads both:

- `orchestration_v2_projection_provider_threads` has the current session, in `nativeThreadRef.nativeId`.
- `orchestration_v2_projection_run_attempts` has the session that each run attempt used, in `nativeThreadId`. This is how `logtrim` finds the earlier logs.

For a native Claude subagent, `logtrim` looks up the session used by the run that launched it. If the attempts disagree or the session is missing, it keeps the log. Older items without a run ID use the provider thread's session.

If an attempt has no session ID, any log from that provider could belong to it. `logtrim` then keeps every chat that has a log from that provider. If T3 Code didn't record the provider either, `logtrim` keeps every chat that has a log. It continues to save.

`logtrim sync --report` shows which threads caused this. Settling them doesn't help. It ends on the next run after T3 Code records the ID or the thread is gone from T3 Code.

## How chats are saved

Before `logtrim` saves a chat, it replaces [passwords and keys](../crates/store/src/redact.rs) with `[redacted]`. It uses the `redact-secret` library and its own rule for short passwords.

`logtrim` saves each chat and its search index in one transaction, so a run that stops partway leaves no half-saved chat. The saved chat matches what T3 Code shows, including after an edit or a rewind. Once all the originals of a chat are gone, the database refuses any change to it.

### What the database holds

The database is one SQLite file, and it isn't encrypted. `chats` has the title, project, dates, and Git details of each chat, and `chat_links` has which chat started which. `sources` has one row per original, with its location and the times it was checked and deleted. The messages are in `blocks`, compressed. `entries` has the position of each message in its block.

The [`store` crate's page](../crates/store/README.md) describes the format and the rules for changing it. If SQLite reports an error in the search index, run `logtrim rebuild-index` to build it again from the saved text.

## When a chat counts as finished

A chat is finished when its T3 Code thread is settled or archived. The [30-day wait](configuration.md#change-how-long-yapstash-waits-before-deleting) starts on that date, or on the date of the last saved activity if that is later.

| Case | What `logtrim` does |
|---|---|
| T3 Code settled the thread by itself | Counts from the day that T3 Code settled it. T3 Code's own settled date is the last time you used the thread. |
| You reopened the thread | Removes the finish date. Settling the thread again starts a new wait. |
| You imported the thread already settled | Waits until you visit the thread or archive it |
| Several threads share a log | Waits until all of them are finished |
| The thread is a side chat | Uses the parent's finish date |
| The thread is a fork or a delegate | Waits until it is settled or archived itself |
| The thread is gone from T3 Code | Uses the last saved finish date, unless T3 Code's deletion record shows that the thread was open again |

A standalone chat never counts as finished. A verified Claude log copy belongs to the original thread for cleanup. Both wait until the retention period has passed since the thread finished and since the copy was last modified.

## Checks before deleting

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="images/before-deleting-dark.svg">
    <img src="images/before-deleting-light.svg" width="100%" alt="logtrim deletes the originals of a chat only if it finished at least 30 days ago, isn't running or pinned, and its T3 messages and session IDs match the saved copy. If any answer is no, it keeps the chat and checks again on the next run.">
  </picture>
</p>

`logtrim` checks a thread together with its logs, side chats, delegates, and forks. If one of them fails a check, all of them stay.

Besides [the cases that you control](how-it-works.md#what-yapstash-never-deletes), such as a pin or an open pull request, `logtrim` keeps the originals if:

- the messages, branch, or pull requests in T3 Code differ from the saved chat
- an original is missing, or `logtrim` can't tell which thread it belongs to
- `logtrim` couldn't check the chat for passwords and keys
- the thread is gone from T3 Code and has no saved finish date
- the delete would also remove a chat that `logtrim` didn't check
- you went back to an earlier message in a Codex chat, which splits the chat across several logs

### Messages between agents

Agents write to each other with tool calls such as `SendMessage` and `delegate_task`. T3 Code puts the message in the recipient's thread, and `logtrim` saves it there. It doesn't save the tool call in the sender's thread.

When a delegate runs on another machine, T3 Code stores its prompt and returned report in the local parent thread. `logtrim` saves those there. Cleanup affects only this machine. If a local delegate's prompt is missing from its thread, the linked group stays.

These messages are therefore not saved:

- a message whose call failed, or a prompt that is scheduled for later
- the reason in `task_cancel` or `t3_thread_interrupt`
- a message that was removed from the recipient's thread before the next run
- a message to a chat on another computer, or to an Antigravity agent that has no thread in T3 Code

### When an app changes how it stores chats

If T3 Code or OpenCode adds a kind of record with words that `logtrim` can't read, `logtrim` reports it and keeps the chat. If the app moves its chats to a newer version of a table or file, such as `statev3.sqlite`, `logtrim` keeps every chat of that app.

`logtrim` can miss these changes:

- A kind of record that it already reads gets another field with words.
- A tool that asks you a question or shows you a message gets a new name. `logtrim` then drops its words like any other tool call.
- The app starts to use a table or database file with an entirely new name.

## How each original is deleted

Both cleanup modes save first. Then `logtrim` follows these steps for each thread that passed the checks:

1. It archives the Claude Code and Codex chats in their own apps, unless [you turned that off](configuration.md#turn-off-other-cleanup).
2. It repeats the checks, and makes sure that no log file has changed since the first check.
3. It records the check time in `sources` only for originals selected for deletion.
4. It removes verified Claude copies while the original log and its T3 Code thread are still available to check.
5. Only with `--delete providers-and-t3`, it asks T3 Code to delete the thread.
6. It deletes the remaining logs.

With `--delete providers`, the T3 Code thread stays live in the archive. Once the provider sessions are gone, the group no longer counts toward `--at-most` in this mode. A later combined cleanup can still delete the thread if it passes the checks again.

| Original | How `logtrim` deletes it |
|---|---|
| T3 Code thread | Sends T3 Code's delete command to its local server |
| Codex chat | Runs `codex delete --force` |
| Claude chat | Removes the log, the folder beside it, and the Claude app's `local_*.json` record |
| OpenCode session | Runs `opencode session delete` |
| Antigravity thread | Deletes the T3 Code thread, and then Antigravity's files in `~/.t3`. It never changes `~/.gemini`. |

### If a cleanup stops halfway

`logtrim` marks each original as deleted in `sources` as soon as it is gone, so the next run knows what is left.

- **The thread is still in T3 Code.** The next run starts again with all the checks.
- **The thread is gone, but some logs are left.** The next run can't compare the thread anymore. It uses the saved finish date and the check from step 3 to delete the remaining logs. A subagent's log that was never checked stays on disk, along with the logs of the chats it belongs to.

`t3`, `codex` and `opencode` each get ten minutes for one command, which normally takes seconds. If one takes longer, `logtrim` stops it, reports it and doesn't ask that program again until the next run. Until then it also keeps the T3 Code threads whose logs that program would delete. The time for a whole sync has no limit.

`logtrim` can't bring back a thread that T3 Code already deleted. You can still search its saved chat.

### Special cases

**Codex forks.** A Codex fork can depend on another chat's log for the start of its history. `logtrim` deletes the fork before that log. If the other chat never had a T3 Code thread, both stay.

**ChatGPT's sidebar.** ChatGPT can still list a deleted Codex chat. `logtrim` asks the app to refresh its list the next time it starts, by clearing `last_full_reconciled_at` in `.codex/sqlite/codex.db`.

**OpenCode's database.** The file doesn't get smaller when sessions are deleted, so `logtrim` rewrites it without the empty space. It also removes the undo files of projects that have no sessions left. It does this only while OpenCode is closed, and never with `--at-most`, `--only`, or an excluded project.
