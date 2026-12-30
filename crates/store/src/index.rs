use crate::{body, codec::Codec, words::is_odd, Entry, Filter, Reader, Who};
use anyhow::{ensure, Context, Result};
use rusqlite::{Connection, Transaction};

// SQLite truncates tokens at twice this length.
const LONGEST: usize = 16 << 10;

pub fn prepare(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE VIRTUAL TABLE temp.spellings USING fts5(text, content='', columnsize=0,
             detail=none, tokenize='unicode61');
         CREATE VIRTUAL TABLE temp.vocab USING fts5vocab(temp, spellings, row)",
    )?;
    Ok(())
}

fn included(entry: &Entry) -> bool {
    entry.who != Who::Injected || entry.names_agent()
}

pub fn add(tx: &Transaction, id: i64, entry: &Entry) -> Result<()> {
    if entry.is_damaged() {
        tx.prepare_cached("INSERT INTO damaged VALUES(?)")?
            .execute([id])?;
    }
    if included(entry) {
        let end = |c: char| c.is_ascii() && !c.is_ascii_alphanumeric();
        if entry.text.split(end).any(|s| s.len() > LONGEST) || entry.text.contains(is_odd) {
            tx.prepare_cached("INSERT INTO unsure VALUES(?)")?
                .execute([id])?;
        }
        tx.prepare_cached("INSERT INTO said(rowid,text) VALUES(?,?)")?
            .execute((id, &entry.text))?;
        tx.prepare_cached("INSERT INTO temp.spellings(rowid,text) VALUES(?,?)")?
            .execute((id, &entry.text))?;
    }
    Ok(())
}

pub fn remove<'a>(tx: &Transaction, entries: impl Iterator<Item = (i64, &'a Entry)>) -> Result<()> {
    let mut delete = tx.prepare_cached("INSERT INTO said(said,rowid,text) VALUES('delete',?,?)")?;
    let mut words = tx.prepare_cached("INSERT INTO temp.spellings(rowid,text) VALUES(?,?)")?;
    for (id, entry) in entries {
        if included(entry) {
            delete.execute((id, &entry.text))?;
            words.execute((id, &entry.text))?;
        }
    }
    adjust_spelling_counts(tx, -1)
}

pub fn finish(tx: &Transaction) -> Result<()> {
    adjust_spelling_counts(tx, 1)
}

// FTS5's Porter tokenizer loses the original endings needed for substring search.
fn adjust_spelling_counts(tx: &Transaction, change: i64) -> Result<()> {
    tx.prepare_cached(
        "INSERT INTO whole SELECT term,doc*? FROM temp.vocab WHERE true
        ON CONFLICT(word) DO UPDATE SET uses=uses+excluded.uses",
    )?
    .execute([change])?;
    if change < 0 {
        tx.execute(
            "DELETE FROM whole WHERE word IN (SELECT term FROM temp.vocab) AND uses=0",
            [],
        )?;
    }
    tx.execute(
        "INSERT INTO temp.spellings(spellings) VALUES('delete-all')",
        [],
    )?;
    Ok(())
}

pub fn rebuild(reader: &mut Reader) -> Result<usize> {
    let tx = reader.db.transaction()?;
    tx.execute_batch(include_str!("index.sql"))?;
    tx.execute_batch(
        "INSERT INTO said(said) VALUES('delete-all');
         INSERT INTO titles(titles) VALUES('rebuild');
         DELETE FROM whole;
         DELETE FROM damaged;
         DELETE FROM unsure;
         DELETE FROM unread;",
    )?;
    let unread = load(&tx, &reader.codec, "SELECT id FROM blocks ORDER BY id")?;
    tx.execute("INSERT INTO said(said) VALUES('optimize')", [])?;
    tx.commit()?;
    Ok(unread)
}

pub fn retry(reader: &mut Reader) -> Result<usize> {
    let tx = reader.db.transaction()?;
    let unread = load(&tx, &reader.codec, "DELETE FROM unread RETURNING block")?;
    tx.commit()?;
    Ok(unread)
}

fn load(tx: &Transaction, codec: &Codec, select: &str) -> Result<usize> {
    let blocks = tx
        .prepare(select)?
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if blocks.is_empty() {
        return Ok(0);
    }
    let mut body = tx.prepare("SELECT chat_id,seq,body FROM blocks WHERE id=?")?;
    let mut locations = tx.prepare("SELECT id,slot FROM entries WHERE block_id=? ORDER BY slot")?;
    let mut unread = 0;
    for block in blocks {
        let mut rows = body.query([block])?;
        let row = rows.next()?.context("missing block")?;
        let owner = (block, row.get(0)?, row.get(1)?);
        let bytes = row.get_ref(2)?.as_blob()?;
        let Ok(entries) = body::slots(tx, codec, owner, bytes, &Filter::default()) else {
            tx.execute("INSERT INTO unread VALUES(?)", [block])?;
            unread += 1;
            continue;
        };
        let mut ids = locations.query([block])?;
        for (slot, entry) in entries {
            let row = ids.next()?.context("missing entry in block")?;
            ensure!(
                row.get::<_, u32>(1)? == slot,
                "missing slot in block {block}"
            );
            add(tx, row.get(0)?, &entry)?;
        }
    }
    finish(tx)?;
    Ok(unread)
}
