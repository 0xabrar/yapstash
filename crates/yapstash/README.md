# How `yapstash` searches

`yapstash` searches saved T3 Code threads after `logtrim` records their removal from T3 Code. Use T3 Code's own search for threads that still exist there.

Run `yapstash` by itself for help and examples. Errors go to standard error.
With `--json`, results and errors go to standard output as JSON. A failed
command still exits with a nonzero status.

```sh
yapstash search --words lock screen wallpaper clock
yapstash search "lock screen" --who human
yapstash search --branch fix/maps --titles
yapstash search --pr 'acme/maps#42' --by-chat
yapstash read t3:ID.N42 --before 2 --after 4
```

This file explains how `yapstash` works inside. To learn how to search with it, read the [`yapstash` skill](../../.agents/skills/yapstash/SKILL.md).

`yapstash` opens `$HOME/.local/share/chats/chats.db` read-only. Tests pass `--home DIR --db FILE` instead, and `yapstash` then uses only the path in `--db`.

## Which chats appear

A chat appears only when it has at least one T3 thread and every T3 thread in the chat has a recorded removal time. Settling or archiving a thread in T3 Code leaves it hidden. A linked provider log can still exist when the chat appears.

Only T3 thread IDs and their unique prefixes identify chats. For example, `yapstash read t3:ID.N42 --before 1` shows a saved message and the preceding message in that thread. If several threads share a provider session, `read` and `search --chat` restrict messages to the named threads. The store keeps one title and Git snapshot for the group.

Provider records support cleanup. They supply no searchable messages, titles, aliases, or token counts. `yapstash` never opens a provider log or checks an app's current list of chats.

### Branches and pull requests

`--branch` matches the exact saved branch, including case. `--pr` accepts `OWNER/REPO#N` or a URL such as `https://github.com/acme/maps/pull/42`. Owner and repository names ignore case. Both filters apply to the same chat. Omit search terms to see all matching messages, or add `--titles` to list matching titles. Search terms still match only the selected text.

The filters use the last branch and explicit pull requests saved from each T3 thread. yapstash never inherits a parent's links or asks GitHub. Older chats with no saved Git details cannot match these filters. Once the thread leaves T3, `read`, `--titles`, and `--by-chat` show the saved details. JSON includes `branch` and `pull_requests` only when known.

### Messages between agents

A message from one agent to another is in the recipient's chat, where its speaker is usually `agent-brief`. The sender's chat doesn't have it. The recipient is often a helper agent, and a plain search covers main chats only. Add `--kind all`, or `--started-by CHAT` for everything that a chat started.

### Changes during a search

A read takes a chat's details and text from one SQLite snapshot. A parallel search checks the original's ID and its T3 Code status again in each connection. If a save adds a live T3 thread to the chat during the search, the worker skips that chat.

## How a search for words works

`yapstash search --words` finds a chat that someone vaguely remembers. It gives one result for each chat, the latest message that has the most of the words. The chats whose best message has the most words come first. Chats with the same number come newest first. A title counts like a message, except with `--who`, `--type` or a date, because a title has none of these.

`logtrim` keeps the [word index](../store/README.md#word-index) in the same database for this. The search asks it how many of the words each message has, and then opens the chats in that order until the page is full. Opening a chat can show that its best message is copied from another chat or left out by a filter such as `--who`. Then the chat goes further down, to where its next best message puts it.

The index covers the chats of agents too, and `--kind all` shows them. They are left out by default because they crowd out the main chats. In December 2026 this replayed 82 earlier searches for a main chat on an archive with 1,308 main chats and about 8,000 agent chats:

| Search | The right chat is in the first 10 |
|---|---|
| `--words`, main chats | 83% |
| `--words`, all chats in one list | 70% |
| Exact text and titles, main chats | 65% |

A ranked index that also weighs how rare a word is found the right chat less often than `--words` and took four times the space.

A cursor for `--words` counts results, so it works only until a saved chat changes. `--words` finds whole words. For a phrase, an ID, a part of a word or a complete count, search for exact text.

## How a search for exact text skips chats

The words of a chat are inside compressed blocks, so a search has to open a block to look for text. The [word index](../store/README.md#word-index) says which messages have all the words of the text. The search lists only the chats of those messages, opens only their blocks, and matches the text as always. The index can cause a needless opening, because it doesn't know the order of the words.

It doesn't help everywhere:

- `--regex` and searches without terms have no words to look up.
- Neither does it help with a part of a word that is in more than 500 different words, such as `e`. The other words of the text still do.
- `--who injected` looks for text that the index leaves out.
- `--chat` doesn't use it. Opening one chat is faster.
- If SQLite reports an error in the index, a search lists every chat and opens every block in its scope. A search with `--words` needs the index, so it fails instead. To repair the index, run `logtrim rebuild-index`.

Without the index, search scans the chat for damaged records. With the index, it checks only the records marked as damaged.

`yapstash` doesn't check the whole index before a search. Damage that SQLite doesn't notice can hide a result until you rebuild the index.

If a search opens a chat that is damaged, it [names the chat](#what-a-result-contains) and goes on with the others. A search or a read doesn't notice damage in a chat that it doesn't open. `logtrim` still checks everything that it reads.

This is how long 246 searches took that agents ran before, in December 2026. The archive had 9,403 chats in 163 MB, and the index took 20 MB in a file of its own. The second archive has the same messages without the tool lines of older versions, ten times over, and 60 of the searches.

| | Typical | One in ten takes longer than | Longest |
|---|---|---|---|
| Without the index | 0.61 s | 0.70 s | 0.93 s |
| With the index | 0.10 s | 0.19 s | 0.38 s |
| Ten times as many messages, without | 0.46 s | 3.11 s | 3.56 s |
| Ten times as many messages, with | 0.12 s | 0.42 s | 1.25 s |

The slowest are phrases of very common words. Many messages have all of the words, and the search has to open each of their chats.
## The MCP server

`yapstash mcp` offers `search` and `read` as MCP tools over standard input and output. Each tool takes `args`, a list of what you would type after `yapstash search` or `yapstash read`. The server runs `yapstash` again for each call, so a tool gives exactly what the command prints.

The server refuses `--db` and `--home` in `args`, so an agent can't open another database. To serve another one, start the server with `yapstash --home DIR --db FILE mcp`.

The server supports MCP version 2026-07-28 and the older versions that start with `initialize`.

## How parallel searches share the computer

Several agents can search at the same time, so `yapstash` limits how many worker threads run in total. Before `yapstash` reads the history, it asks a small scheduler process how many workers it may use.

The first `yapstash` command starts the scheduler. All commands of the same user in the same Linux network namespace share it. The scheduler sends each command one byte, the number of workers. It never receives a query, a path, or any text. It exits after 60 idle seconds.

### How many workers a search gets

The scheduler reads the number of CPUs, Linux's pressure data, and the available memory, including any cgroup v2 limits that it can see. It then sets the total number of workers:

- The total is half of the CPUs. It is a third if the CPUs are under pressure, or if the pressure data is missing.
- The total is at most one worker per GiB of available memory.
- The total is one worker if memory is under pressure, or if the memory data is missing.

These numbers are estimates for scheduling. The scheduler doesn't enforce a memory limit. Each command also applies a limit that it calculates itself.

The number of searches that can run at once is the square root of the total, rounded down. With six workers, two searches can each use three. With nine workers, three searches can each use three.

If the total drops, running searches keep their workers and new searches wait on a local socket. A search gives its workers back when it closes the history or loses its connection. A scheduler that restarts doesn't know about the workers that the old scheduler gave out.

### What the scheduler needs in a sandbox

`yapstash` needs permission to bind and connect to an abstract Unix socket. If a sandbox refuses, `yapstash` prints the scheduler's error and doesn't open the database.

If you allow `yapstash` to run outside Codex's sandbox, allow only the full path of the installed program, followed by `search` or `read`. Put options such as `--json` after `search` or `read`, so that the command still matches the rule. `yapstash` starts the scheduler itself, so the scheduler needs no rule.

## What a result contains

- **Order.** The chat with the latest entry comes first. The matches inside a chat are in the order of the chat.
- **Pages.** A page has up to 30 results and 64 KiB of text. A single result that is larger gets its own page. Use `--limit` to change the number of results.
- **Cursors.** A cursor names the first result of the next page, and it works only with the query that produced it. Chats can change between two pages, and you can change how much of each result you show. If a chat changed, a result can appear twice, but no result is hidden. Later pages leave out messages that are newer than the first page.
- **`saved_only`** is always true.
- **`saved_at`** is when the last complete save ended.
- **`complete`** is true when this query has no more pages of saved results and this page could read every chat that it opened.
- **`unreadable_chats`** lists the threads that this page couldn't read in full because their saved copy is damaged, with the reason. An exact search still shows the matches that it found before the damage. `--words` leaves the chat out. Totals can be too low, and `read` fails if it reaches the damage.
- **`unreadable_records`** lists the damaged log records that `logtrim` found when it saved. `yapstash` doesn't try to read them again.

`yapstash` shows the saved text without changes. `logtrim` replaces the secrets that it recognizes when it saves, but it can miss one, and the database isn't encrypted.

### Why a message can appear twice

An agent's report is in the agent's own chat and in the chat that started the agent, because both chats contain it. A T3 Code thread can also have the report twice. One is the report itself, and the other is the notice that delivered it.
