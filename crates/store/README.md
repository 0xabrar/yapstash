# The `store` crate

`store` is the permanent database of chat text. `logtrim` writes to the database, `yapstash` reads it, and both do so only through this crate.

This file describes the interface, the rules that every change must keep, and the file format. For how the rest of yapstash uses it, read [How yapstash works inside](../../docs/internals.md).

To save a test folder to its own database, run `logtrim sync --home DIR --db FILE`. It reads the settings in `DIR/.config/yapstash/config.toml`. If the folder has 32 or more originals, `logtrim` lowers its own CPU priority.

## Write to the database

```rust
let mut db = Writer::open(path)?;       // creates the database; fails if another writer has it open
let chat = db.save(&Save {              // saves one whole chat, or nothing
	chat: None,                         // Some(id) for a chat that is already saved
	details: &details,                  // replaces every detail, so pass all of them
	originals: &[Original { id, location, read_up_to, tokens }],
	text: Text::Append(&entries),       // or Text::Replace
	active,                             // when anything else happened, such as a tool call
})?;
db.mark_checked(&source_id, now)?;      // a later change to this original clears the mark
db.mark_gone(&source_id, now)?;         // the last original to go marks the chat as deleted
db.set_saved_at(now)?;                  // records that a whole run finished
```

### What `save` guarantees

- `save` commits the text and the positions together. Both are on the disk before `save` returns, so a run after a crash continues from the last committed position.
- If a chat has nothing new, `save` writes nothing.
- `save` calculates `started_at` and `last_at` from the entries and from `active`, which has the first and last time of what isn't saved. `Text::Append` can only move the two dates apart. `Text::Replace` calculates them again, so pass every time that still counts.
- If you save a live chat's original that was marked as gone, `save` marks it as present again.

### Replace the text of a chat

`Text::Replace` saves the supplied transcript as the only version of the chat. An edit or rewind removes superseded entries at commit.

If the chat has other originals, pass their entries again without changes. Otherwise `save` refuses the call. Once its T3 Code thread is gone, keep the provider checkpoint and the saved T3 Code transcript unchanged. New Claude Code and Codex logs use an empty checkpoint. Sync preserves older checkpoint strings and token totals so an existing cleanup can resume.

### Join two chats

If an original in `originals` belongs to another chat, `save` moves it to this chat and removes the other chat. These rules apply:

- You must use `Text::Replace`.
- The other chat's remaining originals move too, including any that are gone. The new text must contain their entries without changes.
- Chats that the other chat started now point to this chat.
- `save` can't remove a chat that a deleted chat names as its parent. Save into that parent chat instead.

### Who can write

`Writer` has every method of `Reader` and sees its own changes.

`Writer` needs the `write` feature, which is on by default. `yapstash` and `extract` turn the feature off, so `cargo check -p yapstash` fails if code in either crate tries to write.

## Read from the database

```rust
let db = Reader::open(path)?;
db.chats()?;                                            // every chat
db.chat(id)?;                                           // one chat: details, dates, deleted_at
db.sources()?;                                          // every original
db.sources_of(chat)?;                                   // the originals of one chat
db.source(&SourceId::of_reference("claude:ID.L42")?)?;  // the original that a reference names
db.saved_at()?;                                         // when the last run finished
db.scan(chat, &Filter { who, kinds, since, until, pattern }, |entry| Ok(true))?;
```

### Connections

- SQLite refuses every write on a `Reader` connection. SQLite may still create the empty `-wal` and `-shm` files that it uses to coordinate with a writer.
- If the folder is read-only, `Reader` opens the database without those files. A read then fails if the database changes during the read.
- A `Reader` shows the database at one moment, so its positions and its text always agree. Use the same `Reader` for a chat's `sources_of` and `scan`.
- Give each thread its own `Reader`, and don't keep a `Reader` open for long.

### Scans

- `scan` returns entries in the order in which they were saved. It stops when the closure returns false.
- If the saved copy of the chat is damaged, the error is `Unreadable`. Other chats may be fine.
- An empty `Filter` returns every entry. To read around a reference, scan the chat and look for the reference.
- `Pattern::literal` and `Pattern::regex` ignore case, and they match one entry at a time. `Pattern::literal` escapes the regular expression syntax.
- `pattern.hits(text)` returns which terms matched. `filter.accepts(&entry)` runs the same test on an entry that isn't saved yet.
- `scan` skips blocks outside the dates, and blocks that the [word index](#word-index) rule out. It decodes every other block in full. It loads shared text only for entries that pass the speaker, kind, and date filters.

### Word index

```rust
let found = db.exact(&filter)?;
db.scan_found(chat, &filter, found.as_ref(), |entry| Ok(true))?;

let matches = db.find(&Words::split("lock screens")?)?;
if let Some(count) = matches.most(chat, usize::MAX) {
    db.scan_found(chat, &filter, Some(&matches.with(chat, count)), |entry| Ok(true))?;
}
```

The word index lives in `chats.db`. Each save writes the compressed blocks and their search terms in one transaction. A failed index write rolls back the whole chat, including the source positions.

- `said` uses the entry ID as its FTS5 row ID. It stores no message text, column sizes, or word positions. The writer feeds it the new messages in memory. Repacking a block leaves its existing entries alone.
- `titles` uses the chat ID and reads title text from `chats`. Triggers update the index when a title changes or a chat joins another chat.
- Both tables use the Porter tokenizer, so `map` matches `maps`. `Words::split` counts the two forms once. The index includes delegates and subagents. It skips injected text that names no agent.
- `whole` counts how many messages contain each spelling before stemming. Exact search uses these spellings to find partial words. A rewind removes the old terms using the previous transcript the writer already read. The last use of a spelling removes it.
- `unsure` keeps messages with long words or unusual case folding in exact searches. `damaged` identifies saved damage markers. Exact search checks the actual text of every candidate.
- An append keeps existing entry IDs. Replacing a transcript changes `info.generation` so a parallel reader rejects old hits if an entry ID was reused. Each reader sees text and words in one SQLite snapshot.

Run `logtrim rebuild-index` to build the index again from saved blocks. The rebuild uses one transaction and needs no originals. It records unreadable blocks in `unread` and exits with an error if any remain. Exact search still visits those blocks. Ranked search reports how many it skipped. The next sync retries just those blocks.

`cargo run --release -p store --example grow -- FILE CHATS WORDS` makes an archive of invented chats, to measure how the index grows.

## Entries and references

An entry has these fields: `Entry { native_id, reference, time, who, to, kind, text, queued, copied_from, same_as }`.

| Field | Meaning |
|---|---|
| `time` | Milliseconds since 1970, in UTC |
| `queued` | True if the message was typed while the agent was still working |
| `copied_from` | The original that this entry was copied from, if the chat was forked from another chat |
| `same_as` | The references of copies of this entry in other originals of the same chat |

**`copied_from`.** Identifies the original source of inherited text. Cleanup checks T3 handoffs. It skips the message bodies of ordinary Claude Code and Codex logs.

**`same_as`.** The store can represent alternate references to an entry. T3 Code messages need no provider transcript references.

### References

A reference is a `SourceId`, a dot, and a position, such as `claude:ID.L42`, `claude:ID.T7`, or `t3:ID.N212`.

- A `SourceId` is the app plus the original's own ID, and it is unique. The original's `location` is its path, which can change.
- The store checks that each reference names an original of the chat, and that a save uses each reference once.
- An edit can reuse positions and entry numbers. Read references and text from the same snapshot.
- If one log line produces several entries, each entry needs its own position.

## Layout 7

A program reads and writes only its own layout. It refuses any other one and leaves the file as it is.

Each chat has one current Git snapshot in `chats.git`. The JSON holds an optional branch and a sorted set of canonical GitHub pull request URLs. SQL NULL means neither is known. Saving details replaces the snapshot even when no messages changed. Deleting the originals preserves it.

### Current transcript

The [schema](src/schema.sql) stores one transcript per chat. Read blocks in sequence and messages in slot order. The reader checks that the slots and blocks are consecutive and that the message count matches `chats.entry_count`.

If the old transcript is a prefix of the new one, the writer appends the suffix. Otherwise it replaces the blocks and their entry locations in one transaction. A redo can bring messages back only if the source supplies them again.

### T3 side chats

Before deleting a T3 family, `logtrim` records the parent in `chat_links` with `kind = 'side'` and saves the inherited finish time and reason on the child. The child's own `chats.kind` stays the same. A fresh T3 read supersedes that evidence.

### What the store protects

The [guards](src/guards.sql) freeze a chat once all its originals are gone. An original keeps its key and native ID. An append can compress the last partial block again without moving a slot. When chats join, the writer checks the entries of absent sources before moving the originals and saving the combined transcript in one transaction.

### How values are encoded

The file uses 4 KiB pages. SQLite returns free pages at commit after FTS5 merges index segments. Each compressed value is a separate Zstandard frame at level 19, and it records its plain size and a checksum.

| Value | Content |
|---|---|
| Block | A frame with the JSON `[[block_id, chat_id, sequence], messages]`. Each message holds the time, speaker, kind, recipient, queued flag, copied source, text, reference, native ID and alternate references, in that order. If the text is a string, it is the literal text. If it is an integer, it is the ID of a value in `texts`. |
| Checkpoint | A frame with the progress string of an original, in UTF-8. The store compares decoded checkpoints, so a new compressor version doesn't invalidate a check. |

### Shared texts

A writer can store a text once in `texts` when the text is at least 256 bytes long and occurs in more than one block. The key is the first eight bytes of the text's SHA-256, read as a signed little-endian integer.

- The writer compares the full text before it reuses a row. If two texts have the same key, the second one stays inline.
- A read checks that the text matches its key. A shared text never points to another shared text.
- Later runs reuse the rows that exist. For new texts, each writer session keeps a temporary table of the ones it has seen. When a text occurs again in another block, the writer stores a shared value and leaves the first copy inline.
- If a text occurs once in each of two runs, both copies can stay inline. This keeps the index small, and a daily run doesn't have to scan the old blocks.
- Two equal messages still have two positions. `block_texts` tracks the blocks that use each shared value. Removing the last such block releases the value.
