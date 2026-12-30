# Search and read

`yapstash search` finds messages and titles in saved chats, and `yapstash read` shows a chat or what was said around a result. Threads that still exist in T3 Code are left out. Neither ever changes the database.

## Sub-features

- `search-words` finds words, with filters for who said it, the dates and the kind of chat.
- `search-best` finds the chats with the most of some words, with `--words`.
- `search-git` filters on the last branch and pull requests saved for each thread.
- `search-titles` finds chats by title.
- `search-agents` finds a message between agents in the chat it went to. Run `cargo test -p yapstash --test cli a_message_between_agents`.
- `search-pages` continues with a cursor.
- `search-hidden` leaves out threads that are still in T3 Code.
- `search-deleted` finds chats whose originals are gone.
- `search-interrupted` covers a reply that only Codex recorded. Run `control-yapstash check`. After cleanup, a search for `backup` should find the T3 Code prompt once. Neither search nor read should return the provider-only reply.
- `search-index` gives the same answers for exact text when the word index is damaged. A search with `--words` fails instead and names `logtrim rebuild-index`. `control-yapstash check` covers both.
- `read-chat` and `read-around` show a chat, or the messages around a reference.

## How to get to it (user POV)

- Run `yapstash search` or `yapstash read` in a terminal.
- Ask an agent that has the `yapstash` skill. It runs the same commands.
- Ask an agent that has the MCP server. See [MCP server](mcp.md).

## Driving it with control-yapstash

Preconditions:

- Before the first save, run `control-yapstash t3-set docker '{"branch":"fix/driver","pullRequests":[{"url":"https://github.com/example/desktop/pull/42","snapshot":{"state":"closed"}}]}'`. Then run `control-yapstash run -- logtrim sync` and expect exit 0.

- **Before cleanup.** Run `control-yapstash run -- yapstash search --kind all`. Expect zero matches. The T3 Code threads are live and the standalone logs are outside search.
- **Delete the settled threads.** Run `control-yapstash run --t3 -- logtrim sync --delete providers-and-t3`. Only the three Docker threads qualify.
- **Git filters.** Run `control-yapstash run -- yapstash search --branch fix/driver` and `control-yapstash run -- yapstash search --pr 'example/desktop#42'`. Each returns two messages in the Docker thread. Searching for `example/desktop#43` returns none.
- **Scope.** Run `control-yapstash run -- yapstash search --chat t3:docker --count` for two messages. Run `control-yapstash run -- yapstash search --kind all --started-by t3:docker` for four messages in the two delegates.
- **Who said it.** Run `control-yapstash run -- yapstash search docker --who human`. Expect one message with `password=[redacted]`.
- **The most words.** Run `control-yapstash run -- yapstash search --words docker laptop update marmalade`. The first chat is `t3:docker`, with `3 of 4 words`.
- **Dates.** Run `control-yapstash run -- yapstash search --since 2100-01-01`. Expect no matches.
- **Titles.** Run `control-yapstash run -- yapstash search --titles`. It includes `Fix Docker on the laptop` and omits `Night dimming`.
- **Pages.** Run `control-yapstash run -- yapstash search --kind all --limit 3 --json`. Repeat with `--cursor` and the returned `next_cursor`. The second page starts with another message.
- **Read a chat.** Run `control-yapstash run -- yapstash read t3:docker`. It prints two messages.
- **Read around a result.** Run `control-yapstash run -- yapstash read t3:docker.N1 --after 1`. It prints both messages.
- **A wrong query.** Run `control-yapstash run -- yapstash search --since soon`. Expect an error and exit code 1.
- **Deleted chats.** Run `control-yapstash run -- yapstash search docker --kind all`. It finds four messages in three chats, each marked `[deleted chat]`.

## Gotchas

- A plain search covers main chats only. Delegates need `--kind all`.
- A `--words` cursor can expire after a save. Start the ranked search again if the archive changed.
- 0 results are a success. The exit code is 0.
- Every transcript ends with `chats.db unchanged`. If it says `CHANGED`, `control-yapstash` fails, and that is a serious bug.
- Each command has its own sandbox. Cross-command scheduler reuse and the idle timeout need separate tests in `crates/yapstash/src/service.rs`.
