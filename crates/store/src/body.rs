use crate::{codec::Codec, Entry, Filter, Found, Unreadable};
use anyhow::{ensure, Context, Result};
use rusqlite::{Connection, ErrorCode, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;

pub const MIN_SHARED: usize = 256;

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Text<'a> {
    Inline(#[serde(borrow)] Cow<'a, str>),
    Shared(i64),
}

#[derive(Serialize, Deserialize)]
struct Message<'a>(
    i64,
    &'a str,
    &'a str,
    Option<Cow<'a, str>>,
    bool,
    Option<String>,
    #[serde(borrow)] Text<'a>,
    String,
    Option<String>,
    Vec<String>,
);

pub fn key(text: &str) -> i64 {
    let digest = Sha256::digest(text.as_bytes());
    i64::from_le_bytes(digest[..8].try_into().unwrap())
}

fn lookup(db: &Connection, codec: &Codec, id: i64) -> Result<Option<String>> {
    let mut query = db.prepare_cached("SELECT body FROM texts WHERE id=?")?;
    let Some(bytes) = query
        .query_row([id], |r| r.get::<_, Vec<u8>>(0))
        .optional()?
    else {
        return Ok(None);
    };
    let value = String::from_utf8(codec.unpack(&bytes)?)?;
    ensure!(key(&value) == id, "incorrect shared text");
    Ok(Some(value))
}

#[cfg(feature = "write")]
pub fn track(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TEMP TABLE seen(id INTEGER PRIMARY KEY, block_id INTEGER) STRICT")?;
    Ok(())
}

#[cfg(feature = "write")]
fn share(db: &Connection, codec: &Codec, block: i64, value: &str) -> Result<Option<i64>> {
    let id = key(value);
    if let Some(existing) = lookup(db, codec, id)? {
        return Ok((existing == value).then_some(id));
    }
    if db
        .prepare_cached("INSERT OR IGNORE INTO temp.seen VALUES(?,?)")?
        .execute([id, block])?
        != 0
    {
        return Ok(None);
    }
    let previous: Option<i64> = db
        .prepare_cached("SELECT block_id FROM temp.seen WHERE id=?")?
        .query_row([id], |r| r.get(0))?;
    if previous == Some(block) {
        return Ok(None);
    }
    db.prepare_cached("INSERT INTO texts VALUES(?,?)")?
        .execute(rusqlite::params![id, codec.pack(value.as_bytes())?])?;
    Ok(Some(id))
}

#[cfg(feature = "write")]
pub fn pack(
    db: &Connection,
    codec: &Codec,
    owner: (i64, i64, i64),
    entries: &[Entry],
) -> Result<(Vec<u8>, Vec<i64>)> {
    let mut shared = Vec::new();
    let mut batch = Vec::with_capacity(entries.len());
    for e in entries {
        let mut text = Text::Inline(Cow::Borrowed(&e.text));
        if e.text.len() >= MIN_SHARED {
            if let Some(id) = share(db, codec, owner.0, &e.text)? {
                shared.push(id);
                text = Text::Shared(id);
            }
        }
        batch.push(Message(
            e.time,
            e.who.as_str(),
            e.kind.as_str(),
            e.to.as_deref().map(Cow::Borrowed),
            e.queued,
            e.copied_from.as_ref().map(ToString::to_string),
            text,
            e.reference.clone(),
            e.native_id.clone(),
            e.same_as.clone(),
        ));
    }
    Ok((codec.pack(&serde_json::to_vec(&(owner, batch))?)?, shared))
}

pub fn slots(
    db: &Connection,
    codec: &Codec,
    block: (i64, i64, i64),
    bytes: &[u8],
    filter: &Filter,
) -> Result<Vec<(u32, Entry)>> {
    let plain = codec.unpack(bytes)?;
    let (owner, batch): ((i64, i64, i64), Vec<Message>) = serde_json::from_slice(&plain)?;
    ensure!(owner == block, "incorrect text block");
    let count: usize = db
        .prepare_cached("SELECT count(*) FROM entries WHERE block_id=?")?
        .query_row([block.0], |r| r.get(0))?;
    ensure!(
        batch.len() == count,
        "wrong message count in block {}",
        block.0
    );
    let mut found = Vec::new();
    for (
        i,
        Message(time, who, kind, to, queued, copied_from, text, reference, native_id, same_as),
    ) in batch.into_iter().enumerate()
    {
        let (who, kind) = (who.parse()?, kind.parse()?);
        if !filter.wants(who, kind) || !filter.timely(time) {
            continue;
        }
        let text = match text {
            Text::Inline(s) => s,
            Text::Shared(id) => Cow::Owned(lookup(db, codec, id)?.context("missing shared text")?),
        };
        if filter.pattern.as_ref().is_some_and(|p| !p.accepts(&text)) {
            continue;
        }
        found.push((
            i.try_into()?,
            Entry {
                native_id,
                reference,
                time,
                who,
                kind,
                text: text.into_owned(),
                to: to.map(Cow::into_owned),
                queued,
                copied_from: copied_from.map(|s| s.parse()).transpose()?,
                same_as,
            },
        ));
    }
    Ok(found)
}

/// An error is [`Unreadable`] if this chat's part of the file is at fault. Errors from `emit`, and
/// those such as too little memory, stay as they are.
pub fn scan(
    db: &Connection,
    codec: &Codec,
    chat: i64,
    filter: &Filter,
    found: Option<&Found>,
    mut emit: impl FnMut(i64, Entry) -> Result<bool>,
) -> Result<()> {
    let mut emit_failed = false;
    let emit = |id, entry| emit(id, entry).inspect_err(|_| emit_failed = true);
    let scanned = scan_blocks(db, codec, chat, filter, found, emit);
    match scanned {
        Err(e) if !emit_failed && is_damage(&e) => Err(e.context(Unreadable { chat })),
        scanned => scanned,
    }
}

fn is_damage(error: &anyhow::Error) -> bool {
    let sqlite = error.downcast_ref::<rusqlite::Error>();
    matches!(
        sqlite.and_then(|e| e.sqlite_error_code()),
        None | Some(ErrorCode::DatabaseCorrupt | ErrorCode::SystemIoFailure)
    )
}

fn scan_blocks(
    db: &Connection,
    codec: &Codec,
    chat: i64,
    filter: &Filter,
    found: Option<&Found>,
    mut emit: impl FnMut(i64, Entry) -> Result<bool>,
) -> Result<()> {
    let expected: usize = db
        .prepare_cached("SELECT entry_count FROM chats WHERE id=?")?
        .query_row([chat], |r| r.get(0))?;
    let mut blocks = db.prepare_cached(
        "SELECT id,seq,first_at,last_at FROM blocks WHERE chat_id=? ORDER BY seq",
    )?;
    let mut locations =
        db.prepare_cached("SELECT id,slot FROM entries WHERE block_id=? ORDER BY slot")?;
    let mut load = db.prepare_cached("SELECT body FROM blocks WHERE id=?")?;
    let mut rows = blocks.query([chat])?;
    let mut count = 0;
    let mut seq = 0;
    while let Some(r) = rows.next()? {
        let block = r.get(0)?;
        ensure!(r.get::<_, i64>(1)? == seq, "missing block");
        let mut ids = Vec::new();
        let mut entries = locations.query([block])?;
        while let Some(entry) = entries.next()? {
            ensure!(
                entry.get::<_, usize>(1)? == ids.len(),
                "missing slot in block {block}"
            );
            ids.push(entry.get::<_, i64>(0)?);
        }
        count += ids.len();
        let owner = (block, chat, seq);
        seq += 1;
        if r.get::<_, i64>(2)? > filter.until.unwrap_or(i64::MAX)
            || r.get::<_, i64>(3)? < filter.since.unwrap_or(i64::MIN)
            || found.is_some_and(|f| !ids.iter().any(|&id| f.has(id)))
        {
            continue;
        }
        let mut data = load.query([block])?;
        let bytes = data
            .next()?
            .context("missing text block")?
            .get_ref(0)?
            .as_blob()?;
        let batch =
            slots(db, codec, owner, bytes, filter).with_context(|| format!("block {block}"))?;
        for (slot, entry) in batch {
            let id = *ids.get(slot as usize).context("missing entry in block")?;
            if found.is_none_or(|f| f.has(id)) && !emit(id, entry)? {
                return Ok(());
            }
        }
    }
    ensure!(count == expected, "truncated chat");
    Ok(())
}
