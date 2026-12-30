use crate::{
    body, codec::Codec, index, reader::check_schema, Activity, Details, Entry, Filter, Reader,
    SourceId, Tokens, SCHEMA,
};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, File, TryLockError},
    ops::Deref,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
    time::Duration,
};

const BLOCK_TEXT: usize = 512 << 10;

/// One original as it stands after this save.
#[derive(Clone, Debug)]
pub struct Original {
    pub id: SourceId,
    pub location: String,
    pub read_up_to: String,
    pub tokens: Tokens,
}

#[derive(Clone, Copy, Debug)]
pub enum Text<'a> {
    Append(&'a [Entry]),
    /// Takes the place of everything saved. Entries of originals that are not part of this
    /// save, such as one that is gone, have to be in here again exactly as they were.
    Replace(&'a [Entry]),
}

#[derive(Clone, Copy, Debug)]
pub struct Save<'a> {
    /// None starts a new chat.
    pub chat: Option<i64>,
    pub details: &'a Details,
    /// The originals this text came from. Others the chat has are left alone.
    pub originals: &'a [Original],
    pub text: Text<'a>,
    /// What else happened in the part that `text` covers.
    pub active: Activity,
}

const INDEX_WRITE: &str =
    "cannot update the word index. To rebuild it, run `logtrim rebuild-index`";
const TITLE_WRITE: &str =
    "cannot update the chat or its title. If the index is damaged, run `logtrim rebuild-index`";

/// The only way to change the database. Only one can exist at a time, across programs.
/// It also reads, and sees its own changes.
pub struct Writer {
    reader: Reader,
    _lock: File,
}
impl Deref for Writer {
    type Target = Reader;
    fn deref(&self) -> &Reader {
        &self.reader
    }
}

impl Writer {
    /// Opens or creates the database. Fails at once while another writer has it.
    pub fn open(path: &Path) -> Result<Self> {
        let dir = match path.parent().context("invalid database path")? {
            p if p.as_os_str().is_empty() => Path::new("."),
            p => p,
        };
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("cannot create {}", dir.display()))?;
        let path = &path.canonicalize().unwrap_or(path.into());
        let lock = lock(path)?;
        if !path.try_exists()? {
            create_private_file_durably(path, dir)?;
        }
        let db = connect(path).with_context(|| format!("cannot open {}", path.display()))?;
        Ok(Self {
            reader: Reader::writable(db)?,
            _lock: lock,
        })
    }

    /// Saves one chat, all of it or nothing, and returns its number.
    ///
    /// An original that was saved as another chat moves to this one, and the other chat is
    /// removed. That needs [`Text::Replace`]. Originals of the other chat that are not part of
    /// this save, such as one that is gone, move along, so what they said has to be in the new
    /// text exactly as it was.
    pub fn save(&mut self, save: &Save) -> Result<i64> {
        Ok(self.save_changes(save)?.0)
    }

    /// Record the effective finish and the specific parent it came from together.
    pub fn save_side(&mut self, chat: &crate::Chat) -> Result<()> {
        let tx = self.begin()?;
        ensure_live(&tx, chat.id)?;
        let parent = chat
            .details
            .started_by
            .context("a side chat needs a parent")?;
        describe(&tx, chat.id, &chat.details)?;
        tx.execute(
            "UPDATE chat_links SET kind='side' WHERE child=? AND parent=? AND kind!='side'",
            params![chat.id, parent],
        )?;
        Ok(tx.commit()?)
    }

    /// Returns the chat number and whether this transaction changed the archive.
    pub fn save_changes(&mut self, save: &Save) -> Result<(i64, bool)> {
        let codec = &self.reader.codec;
        let tx = self
            .reader
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before = tx.total_changes();
        let id = match save.chat {
            Some(id) => {
                ensure_live(&tx, id)?;
                id
            }
            None => {
                ensure!(
                    !save.originals.is_empty(),
                    "a chat needs at least one original"
                );
                tx.query_row(
                    "INSERT INTO chats(app,kind,state,cached_in,uncached_in,output)
                     VALUES(?,?,'live',0,0,0) RETURNING id",
                    params![save.details.app, save.details.kind],
                    |r| r.get(0),
                )?
            }
        };
        let (Text::Append(entries) | Text::Replace(entries)) = save.text;
        let replace = matches!(save.text, Text::Replace(_));
        let mut emptied = BTreeSet::new();
        for o in save.originals {
            if let Some(other) = owner(&tx, &o.id)?.filter(|c| *c != id) {
                ensure!(replace, "{} is already saved as chat {other}", o.id);
                ensure_live(&tx, other)?;
                emptied.insert(other);
            }
        }
        let mut tail = entries;
        if replace {
            for &chat in emptied.iter().chain([&id]) {
                let mut previous = Vec::new();
                let mut ids = Vec::new();
                body::scan(&tx, codec, chat, &Filter::default(), None, |id, e| {
                    ids.push(id);
                    previous.push(e);
                    Ok(true)
                })?;
                keep_the_rest(&tx, chat, save.originals, entries, &previous)?;
                if chat == id && entries.starts_with(&previous) {
                    tail = &entries[previous.len()..];
                } else if !previous.is_empty() {
                    index::remove(&tx, ids.into_iter().zip(&previous)).context(INDEX_WRITE)?;
                    tx.execute("DELETE FROM blocks WHERE chat_id=?", [chat])?;
                    tx.execute("UPDATE chats SET entry_count=0 WHERE id=?", [chat])?;
                    tx.execute("UPDATE info SET generation=random()", [])?;
                }
            }
        }
        for o in save.originals {
            let previous = tx
                .prepare_cached("SELECT read_up_to FROM sources WHERE store=? AND id=?")?
                .query_row(params![o.id.store, o.id.id], |r| r.get::<_, Vec<u8>>(0))
                .optional()?;
            let sql = if previous.is_some() {
                "UPDATE sources SET checked_at=NULL,
                   (chat_id,ref,present,gone_at,read_up_to,cached_in,uncached_in,output)
                   = (?3,?4,1,NULL,?5,?6,?7,?8)
                 WHERE store=?1 AND id=?2 AND (chat_id,ref,present,read_up_to,cached_in,uncached_in,output)
                   IS NOT (?3,?4,1,?5,?6,?7,?8)"
            } else {
                "INSERT INTO sources(store,id,chat_id,ref,present,read_up_to,cached_in,uncached_in,output)
                 VALUES(?,?,?,?,1,?,?,?,?)"
            };
            let checkpoint = match previous {
                Some(bytes) if codec.unpack(&bytes)? == o.read_up_to.as_bytes() => bytes,
                _ => codec.pack(o.read_up_to.as_bytes())?,
            };
            tx.prepare_cached(sql)?.execute(params![
                o.id.store,
                o.id.id,
                id,
                o.location,
                checkpoint,
                o.tokens.cached_in,
                o.tokens.uncached_in,
                o.tokens.output
            ])?;
        }
        if replace {
            for other in &emptied {
                tx.execute("UPDATE sources SET chat_id=? WHERE chat_id=?", [id, *other])?;
            }
            check_references(entries, sources(&tx, id)?.iter())?;
        } else {
            check_references(entries, save.originals.iter().map(|o| &o.id))?;
        }
        for other in emptied {
            remove_emptied(&tx, other, id)?;
        }
        if !tail.is_empty() {
            pack(&tx, codec, id, tail)?;
            tx.execute(
                "UPDATE chats SET entry_count=entry_count+? WHERE id=?",
                params![tail.len(), id],
            )?;
        }
        date(&tx, id, save)?;
        describe(&tx, id, save.details)?;
        if save.originals.iter().any(|o| o.id.store == crate::App::T3) {
            tx.execute(
                "UPDATE chat_links SET kind=? WHERE child=? AND kind='side'",
                params![save.details.kind, id],
            )?;
        }
        let changed = tx.total_changes() != before;
        tx.commit()?;
        Ok((id, changed))
    }

    /// Records that the saved copy matched this original.
    pub fn mark_checked(&mut self, original: &SourceId, at: i64) -> Result<()> {
        let tx = self.begin()?;
        let changed = tx.execute(
            "UPDATE sources SET checked_at=? WHERE store=? AND id=?",
            params![at, original.store, original.id],
        )?;
        ensure!(changed == 1, "{original} was never saved");
        Ok(tx.commit()?)
    }

    /// Records that an original no longer exists. With its last one gone the chat becomes
    /// deleted, and from then on nothing can change it. Returns whether that happened.
    pub fn mark_gone(&mut self, original: &SourceId, at: i64) -> Result<bool> {
        let tx = self.begin()?;
        let id = owner(&tx, original)?.with_context(|| format!("{original} was never saved"))?;
        ensure_live(&tx, id)?;
        tx.execute(
            "UPDATE sources SET present=0,gone_at=? WHERE store=? AND id=? AND present=1",
            params![at, original.store, original.id],
        )?;
        let deleted = tx.execute(
            "UPDATE chats SET state='deleted',deleted_at=?1 WHERE id=?2
             AND NOT EXISTS(SELECT 1 FROM sources WHERE chat_id=?2 AND present=1)",
            params![at, id],
        )?;
        tx.commit()?;
        Ok(deleted == 1)
    }

    /// Replace the index from the saved blocks. Returns the number of unreadable blocks.
    pub fn rebuild_index(&mut self) -> Result<usize> {
        index::rebuild(&mut self.reader)
    }

    /// Retry just the blocks a previous rebuild could not decode.
    pub fn retry_unread(&mut self) -> Result<usize> {
        index::retry(&mut self.reader).context(INDEX_WRITE)
    }

    pub fn live_t3_entries(&self) -> Result<usize> {
        Ok(self.reader.db.query_row(
            "SELECT coalesce(sum(entry_count),0) FROM chats WHERE state='live' AND app='t3'",
            [],
            |r| r.get(0),
        )?)
    }

    /// Records that a whole save run finished.
    pub fn set_saved_at(&mut self, at: i64) -> Result<()> {
        self.reader
            .db
            .execute("UPDATE info SET saved_at=?", [at])
            .map(|_| ())
            .map_err(Into::into)
    }

    fn begin(&mut self) -> Result<Transaction<'_>> {
        Ok(self
            .reader
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }
}

fn lock(path: &Path) -> Result<File> {
    let mut name = path.as_os_str().to_owned();
    name.push(".lock");
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&name)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => {
            bail!("another program is already writing {}", path.display())
        }
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

fn create_private_file_durably(path: &Path, dir: &Path) -> Result<()> {
    File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    Ok(File::open(dir)?.sync_all()?)
}

fn make_every_commit_reach_the_disk(db: &Connection) -> Result<()> {
    Ok(db.execute_batch("PRAGMA synchronous=FULL")?)
}

fn connect(path: &Path) -> Result<Connection> {
    let mut db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::from_secs(30))?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA page_size=4096")?;
    make_every_commit_reach_the_disk(&db)?;
    let empty = db.query_row("SELECT count(*)=0 FROM sqlite_master", [], |r| r.get(0))?;
    if empty {
        db.execute_batch("PRAGMA auto_vacuum=FULL")?;
        db.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
        let tx = db.transaction()?;
        tx.execute_batch(include_str!("schema.sql"))?;
        tx.execute_batch(include_str!("guards.sql"))?;
        tx.execute_batch(include_str!("index.sql"))?;
        tx.execute("INSERT INTO info(schema) VALUES(?)", [SCHEMA])?;
        tx.commit()?;
    }
    check_schema(&db)?;
    body::track(&db)?;
    index::prepare(&db)?;
    Ok(db)
}

fn owner(tx: &Transaction, original: &SourceId) -> Result<Option<i64>> {
    Ok(tx
        .prepare_cached("SELECT chat_id FROM sources WHERE store=? AND id=?")?
        .query_row(params![original.store, original.id], |r| r.get(0))
        .optional()?)
}

fn sources(tx: &Transaction, chat: i64) -> Result<Vec<SourceId>> {
    let found = tx
        .prepare_cached("SELECT store,id FROM sources WHERE chat_id=?")?
        .query_map([chat], |r| {
            Ok(SourceId {
                store: r.get(0)?,
                id: r.get(1)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(found)
}

fn ensure_live(tx: &Transaction, chat: i64) -> Result<()> {
    let state: Option<String> = tx
        .prepare_cached("SELECT state FROM chats WHERE id=?")?
        .query_row([chat], |r| r.get(0))
        .optional()?;
    match state.as_deref() {
        Some("live") => Ok(()),
        Some(_) => bail!("chat {chat} is deleted and can never change"),
        None => bail!("there is no chat {chat}"),
    }
}

fn check_references<'a>(
    entries: &[Entry],
    originals: impl Iterator<Item = &'a SourceId>,
) -> Result<()> {
    let originals: HashSet<_> = originals.collect();
    let mut seen = HashSet::new();
    for reference in entries
        .iter()
        .flat_map(|e| std::iter::once(&e.reference).chain(&e.same_as))
    {
        ensure!(
            originals.contains(&SourceId::of_reference(reference)?),
            "{reference} points into an original that is not part of this save"
        );
        ensure!(seen.insert(reference), "{reference} is used twice");
    }
    Ok(())
}

fn keep_the_rest(
    tx: &Transaction,
    chat: i64,
    originals: &[Original],
    entries: &[Entry],
    previous: &[Entry],
) -> Result<()> {
    let all = sources(tx, chat)?;
    let others: HashSet<_> = all
        .iter()
        .filter(|s| originals.iter().all(|o| o.id != **s))
        .collect();
    if others.is_empty() {
        return Ok(());
    }
    let mut kept = HashMap::new();
    for entry in entries {
        for reference in std::iter::once(&entry.reference).chain(&entry.same_as) {
            kept.insert(reference, entry);
        }
    }
    for old in previous {
        for reference in std::iter::once(&old.reference).chain(&old.same_as) {
            if others.contains(&SourceId::of_reference(reference)?) {
                ensure!(
                        kept.get(reference).is_some_and(
                            |new| old.native_id == new.native_id && same_content(old, new)
                        ),
                        "the new text of chat {chat} would lose {reference}"
                    );
            }
        }
    }
    Ok(())
}

fn same_content(old: &Entry, entry: &Entry) -> bool {
    old.time == entry.time
        && old.who == entry.who
        && old.kind == entry.kind
        && old.to == entry.to
        && old.text == entry.text
        && old.queued == entry.queued
        && old.copied_from == entry.copied_from
}

fn remove_emptied(tx: &Transaction, chat: i64, heir: i64) -> Result<()> {
    tx.execute(
        "DELETE FROM chat_links WHERE child=? OR (child=? AND parent=?)",
        [chat, heir, chat],
    )?;
    tx.execute(
        "UPDATE chat_links SET parent=? WHERE parent=?",
        [heir, chat],
    )?;
    tx.execute("DELETE FROM chats WHERE id=?", [chat])
        .context(TITLE_WRITE)?;
    Ok(())
}

fn date(tx: &Transaction, chat: i64, save: &Save) -> Result<()> {
    let mut active = save.active;
    let (Text::Append(entries) | Text::Replace(entries)) = save.text;
    active.join(entries.iter().map(|e| e.time).collect());
    if matches!(save.text, Text::Append(_)) {
        let before: [Option<i64>; 2] = tx.query_row(
            "SELECT started_at,last_at FROM chats WHERE id=?",
            [chat],
            |r| Ok([r.get(0)?, r.get(1)?]),
        )?;
        active.join(before.into_iter().flatten().collect());
    }
    tx.execute(
        "UPDATE chats SET started_at=?1,last_at=?2
         WHERE id=?3 AND (started_at,last_at) IS NOT (?1,?2)",
        params![active.times().min(), active.times().max(), chat],
    )?;
    Ok(())
}

fn pack(tx: &Transaction, codec: &Codec, chat: i64, entries: &[Entry]) -> Result<()> {
    let Some(first) = entries.first() else {
        return Ok(());
    };
    let mut seq = 0;
    let mut open = vec![];
    let mut last = tx.prepare_cached(
        "SELECT id,seq,body FROM blocks WHERE chat_id=? ORDER BY seq DESC LIMIT 1",
    )?;
    let mut rows = last.query([chat])?;
    let mut reuse = None;
    if let Some(r) = rows.next()? {
        let id = r.get(0)?;
        seq = r.get::<_, i64>(1)?;
        open = body::slots(
            tx,
            codec,
            (id, chat, seq),
            r.get_ref(2)?.as_blob()?,
            &Filter::default(),
        )?
        .into_iter()
        .map(|(_, e)| e)
        .collect();
        if open.iter().map(|e| e.text.len()).sum::<usize>() + first.text.len() <= BLOCK_TEXT {
            reuse = Some(id);
        } else {
            open.clear();
            seq += 1;
        }
    }
    drop(rows);
    let mut insert = tx.prepare_cached("INSERT INTO entries(block_id,slot) VALUES(?,?)")?;
    let mut remaining = entries;
    while !remaining.is_empty() {
        let old = open.len();
        let mut size = open.iter().map(|e| e.text.len()).sum::<usize>();
        while let Some(e) = remaining.first() {
            if !open.is_empty() && size + e.text.len() > BLOCK_TEXT {
                break;
            }
            size += e.text.len();
            open.push(e.clone());
            remaining = &remaining[1..];
        }
        let times = || open.iter().map(|e| e.time);
        let block = match reuse.take() {
            Some(id) => id,
            None => tx.query_row("SELECT coalesce(max(id),0)+1 FROM blocks", [], |r| r.get(0))?,
        };
        let (bytes, shared) = body::pack(tx, codec, (block, chat, seq), &open)?;
        tx.execute("INSERT INTO blocks(id,chat_id,seq,first_at,last_at,body) VALUES(?,?,?,?,?,?)
             ON CONFLICT(id) DO UPDATE SET (first_at,last_at,body)=(excluded.first_at,excluded.last_at,excluded.body)",
             params![block,chat,seq,times().min(),times().max(),bytes])?;
        for text in shared {
            tx.prepare_cached("INSERT OR IGNORE INTO block_texts VALUES(?,?)")?
                .execute([block, text])?;
        }
        for (slot, entry) in open.iter().enumerate().skip(old) {
            let id = insert.insert(params![block, slot])?;
            index::add(tx, id, entry).context(INDEX_WRITE)?;
        }
        seq += 1;
        open.clear();
    }
    index::finish(tx).context(INDEX_WRITE)
}

fn describe(tx: &Transaction, id: i64, d: &Details) -> Result<()> {
    if let Some(parent) = d.started_by {
        tx.execute(
            "INSERT INTO chat_links(child,parent,kind) VALUES(?,?,?)
          ON CONFLICT(child) DO UPDATE SET parent=excluded.parent,kind=excluded.kind
          WHERE parent != excluded.parent OR (kind != 'side' AND kind != excluded.kind)",
            params![id, parent, d.kind],
        )?;
    } else {
        tx.execute("DELETE FROM chat_links WHERE child=?", [id])?;
    }
    let git = (d.git != crate::Git::default())
        .then(|| serde_json::to_string(&d.git))
        .transpose()?;
    tx.prepare_cached("UPDATE chats SET
      (app,kind,title,project,provider,model,finished_at,finished_how,cached_in,uncached_in,output,git)
       = (?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
       WHERE id=?1 AND (app,kind,title,project,provider,model,finished_at,finished_how,cached_in,uncached_in,output,git)
       IS NOT (?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)")?
     .execute(params![id,d.app,d.kind,d.title,d.project,d.provider,d.model,d.finished.map(|f|f.at),
       d.finished.map(|f|f.how),d.tokens.cached_in,d.tokens.uncached_in,d.tokens.output,git]).context(TITLE_WRITE)?;
    Ok(())
}
