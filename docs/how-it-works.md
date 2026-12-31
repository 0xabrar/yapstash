# How yapstash works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="images/how-it-helps-dark.svg">
    <img src="images/how-it-helps-light.svg" width="100%" alt="Every day, yapstash saves the words from your T3 Code threads. You can then ask any agent: how did we fix Docker on my laptop? 30 days after you're done with a thread, the thread and its Claude, Codex, or OpenCode log are deleted, and you get the gigabytes back.">
  </picture>
</p>

yapstash has two programs. `logtrim` saves your chats and deletes the old logs. `yapstash` searches what was saved. Your agents search through the MCP server or the skill, and both give the same results.

## What yapstash saves

Most T3 Code threads are stored twice: once in T3 Code, and once in a log that Claude Code, Codex, or OpenCode keeps. `logtrim` saves the conversation from T3 Code and never from the log. It only works out which thread a log belongs to, so it can check the thread before removing the log.

| Saved in full | Not saved |
|---|---|
| Messages and replies | Tool calls and their output |
| Briefs, follow-ups, and reports between agents | Screenshots, images, and audio |
| Questions, answers, and plans | The agent's thinking |
| Notes and errors that the app showed you | Code that an agent wrote, because git has it |
| Titles, projects, models, dates, branches, and pull request links | |

**If a reply exists only in a log, deleting that log loses the reply.** This can happen if a run stops before T3 Code records the reply. A few messages between agents [never reach T3 Code](internals.md#messages-between-agents), so they aren't saved either.

One thread can have several logs, for example if you switched from Codex to Claude Code and back. `logtrim` finds them with the session IDs that T3 Code recorded. If two threads share a log, the log stays until you're done with both.

## The life of a thread

The diagrams show cleanup with `--delete providers-and-t3`. Use `--delete providers` to keep every thread in T3 Code.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="images/life-of-a-thread-dark.svg">
    <img src="images/life-of-a-thread-light.svg" width="100%" alt="While a thread is in use, it is saved every day. After you settle it, it is still on your disk. 30 days later it is deleted, but you can still search it.">
  </picture>
</p>

1. **You use the thread.** `logtrim` saves its new messages once a day. If you edit a message or go back to an earlier one, the next run updates the saved copy to match T3 Code.
2. **You settle or archive it in T3 Code.** This doesn't free up any space, because the thread and its logs stay on your disk.
3. **30 days pass.** You can [change how long yapstash waits](configuration.md#change-how-long-yapstash-waits-before-deleting). If you reopen the thread, the wait starts over when you settle it again.
4. **`logtrim` checks the saved copy against T3 Code and removes eligible logs.** With `--delete providers`, you can still open and search the thread in T3 Code. To continue the conversation, you may need a new provider session. With `--delete providers-and-t3`, you can search the saved copy in `yapstash`, but you can't reopen the thread.

The last step happens only if you [turn on deletion](setup.md#turn-on-deletion).

LogTrim checks related threads together in both modes. Settling a thread also settles its side chats. Forks, and threads that an agent handed work to, have to be settled or archived too. Until they are, the whole group stays.

If a deletion fails partway, `logtrim` keeps what's left and tries again on the next run. ChatGPT's sidebar may still show a deleted chat until the app refreshes.

If your computer is off for a day, the next run saves what is still in T3 Code. A thread that you create and delete between two runs is never saved.

## Where to search for a thread

| The thread is | Search with |
|---|---|
| Still in T3 Code, settled or not | T3 Code's own search |
| Gone from T3 Code | `yapstash` |

The MCP server and the skill tell your agents to search both. `yapstash` leaves out threads that are still in T3 Code, so your agent doesn't find the same thread twice. If you delete a saved thread in T3 Code yourself, you can find it with `yapstash` after the next run.

If you remember the branch or pull request, try `yapstash search --branch fix/lock-screen` or `yapstash search --pr 'example/desktop#42'`. Both use the details from the last time `logtrim` saved the thread.

## What yapstash never deletes

`logtrim` doesn't delete a chat that:

- has something running, a schedule, or an open pull request
- is pinned in T3 Code (unless you archive it), snoozed in T3 Code, pinned in Codex, or still open in its app
- belongs to a T3 Code thread that hasn't been settled or archived
- has no link to a T3 Code thread, either directly or through a verified parent
- used a provider that T3 Code [is missing a session ID for](internals.md#how-a-t3-code-thread-keeps-its-earlier-logs), because `logtrim` can't tell which of that provider's logs to protect
- has words in T3 Code or OpenCode that `logtrim` can't read because [its app changed how it stores chats](internals.md#when-an-app-changes-how-it-stores-chats)
- fails one of the [checks before deleting](internals.md#checks-before-deleting), for example because the thread has changed since the last save

Run `logtrim sync --report --stays` to see which provider sessions stay and why. To include chats with no provider sessions, run `logtrim sync --report --delete providers-and-t3 --stays`.

Claude Code sometimes copies a T3 session into a separate log. If every record is a [verified copy](internals.md#how-a-log-is-matched-to-its-thread), both logs wait until the original qualifies and the copy has gone unchanged for the full retention period. An **unverified Claude fork from T3 Code** stays on disk. It can contain later work or lack the original log needed to check it.

If a thread stays after its pull request was merged, link the pull request to the thread again. `logtrim` asks T3 Code, not GitHub, whether the pull request is open.

## Chats outside T3 Code

If you start a chat directly in Claude Code, Codex, or OpenCode, `logtrim` doesn't save its messages or delete it. It stays on your disk even if you archive it in that app.

If you import the chat into T3 Code, `logtrim` treats it like any other thread. An imported thread can arrive already settled. `logtrim` keeps it until you open it once or archive it in T3 Code.

## Privacy

Your chats stay on your computer, in `~/.local/share/chats/chats.db`. The same file has an index of the words in your chats, which makes searches faster. Only your user can read the file.

Before `logtrim` saves a chat, it replaces anything that looks like a [password or a key](../crates/store/src/redact.rs) with `[redacted]`.

## If you leave out a provider or a project

If you [leave out a provider or a project](configuration.md#choose-which-providers-and-projects-to-include), `logtrim` won't save or delete its chats.

Some T3 Code threads use more than one provider. For example, you start a thread with Claude Code, and it hands some of the work to Codex. If you leave out Codex, `logtrim` leaves out that whole thread, including the Claude Code part.

Leaving out a project also leaves out any chats that agents started from it.
