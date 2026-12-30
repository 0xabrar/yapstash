//! What T3 and OpenCode have in common: both keep their chats as rows in a SQLite database
//! that they go on changing. This reads such a database without ever writing to it, and works
//! out which rows of a chat are new since an earlier read.

use anyhow::{ensure, Context, Result};
use rusqlite::{Connection, ErrorCode, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    cell::OnceCell,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use store::Entry;

pub struct Database {
    path: PathBuf,
    opened: OnceCell<Opened>,
}

struct Opened {
    db: Connection,
    frozen: Option<SystemTime>,
}

impl Database {
    /// None when there is no such file. A file that is there but can't be read is an error on
    /// first use, so it never looks like a store without chats.
    pub fn at(path: PathBuf) -> Result<Option<Self>> {
        Ok(path.try_exists()?.then_some(Self {
            path,
            opened: OnceCell::new(),
        }))
    }

    /// Everything read inside `f` is from the same moment.
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.read_once(f)
            .with_context(|| format!("cannot read {}", self.path.display()))
    }

    fn read_once<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        if self.opened.get().is_none() {
            let _ = self.opened.set(self.open()?);
        }
        let opened = self.opened.get().context("not open")?;
        // Ended after every read, so that T3 and OpenCode can tidy up their files meanwhile.
        let moment = opened.db.unchecked_transaction()?;
        let result = f(&moment)?;
        drop(moment);
        if let Some(age) = opened.frozen {
            ensure!(
                self.age()? == age && !self.pending()?,
                "it changed while it was being read"
            );
        }
        Ok(result)
    }

    fn open(&self) -> Result<Opened> {
        match self.connect("") {
            Ok(db) => Ok(Opened { db, frozen: None }),
            // In a folder that can't be written, SQLite can't make the files it uses to
            // coordinate with a writer. A file with nothing pending can be read without them.
            Err(e)
                if matches!(
                    e.sqlite_error_code(),
                    Some(ErrorCode::CannotOpen | ErrorCode::ReadOnly)
                ) && !self.pending()? =>
            {
                let frozen = Some(self.age()?);
                let db = self.connect("?immutable=1")?;
                Ok(Opened { db, frozen })
            }
            Err(e) => Err(e.into()),
        }
    }

    fn connect(&self, how: &str) -> rusqlite::Result<Connection> {
        let path = self.path.to_string_lossy();
        let path = path
            .replace('%', "%25")
            .replace('?', "%3F")
            .replace('#', "%23");
        let db = Connection::open_with_flags(
            format!("file:{path}{how}"),
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch("PRAGMA query_only=ON")?;
        db.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))?;
        Ok(db)
    }

    fn age(&self) -> Result<SystemTime> {
        Ok(self.path.metadata()?.modified()?)
    }

    fn pending(&self) -> Result<bool> {
        for end in ["-wal", "-journal"] {
            let mut name = self.path.clone().into_os_string();
            name.push(end);
            if Path::new(&name).try_exists()? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

pub type Placed = ((i64, i64), Entry);

pub struct Table<'a> {
    pub rows: &'a str,
    pub entries: &'a dyn Fn(i64) -> Result<Vec<Placed>>,
}

#[derive(Serialize, Deserialize, Default)]
struct Position {
    version: u32,
    tables: Vec<Seen>,
    last: Option<(i64, i64)>,
}

#[derive(Serialize, Deserialize, Default)]
struct Seen {
    rows: usize,
    check: String,
}

pub struct News {
    pub entries: Vec<Entry>,
    pub whole: bool,
    pub read_up_to: String,
}

pub fn news(
    db: &Connection,
    version: u32,
    chat: &str,
    tables: &[Table],
    read_up_to: Option<&str>,
) -> Result<News> {
    let saved = read_up_to
        .and_then(|s| serde_json::from_str::<Position>(s).ok())
        .filter(|p| p.version == version && p.tables.len() == tables.len());
    if let Some(saved) = saved {
        if let Some(news) = after(db, chat, tables, saved, false)? {
            return Ok(news);
        }
    }
    let start = Position {
        version,
        tables: tables.iter().map(|_| Seen::default()).collect(),
        last: None,
    };
    after(db, chat, tables, start, true)?.context("a chat that does not start at its start")
}

fn after(
    db: &Connection,
    chat: &str,
    tables: &[Table],
    mut at: Position,
    whole: bool,
) -> Result<Option<News>> {
    let mut placed = vec![];
    for (table, seen) in tables.iter().zip(&mut at.tables) {
        let Some(new) = new_rows(db, chat, table.rows, seen)? else {
            return Ok(None);
        };
        for row in new {
            placed.extend((table.entries)(row)?);
        }
    }
    placed.sort_by_key(|(place, _)| *place);
    if let (Some((first, _)), Some(last)) = (placed.first(), at.last) {
        if *first <= last {
            return Ok(None);
        }
    }
    if let Some((last, _)) = placed.last() {
        at.last = Some(*last);
    }
    Ok(Some(News {
        entries: placed.into_iter().map(|(_, entry)| entry).collect(),
        whole,
        read_up_to: serde_json::to_string(&at)?,
    }))
}

fn new_rows(db: &Connection, chat: &str, sql: &str, seen: &mut Seen) -> Result<Option<Vec<i64>>> {
    let mut statement = db.prepare_cached(sql)?;
    let mut rows = statement.query([chat])?;
    let mut hash = Sha256::new();
    let mut count = 0;
    let mut new = vec![];
    while let Some(row) = rows.next()? {
        hash.update(row.get_ref(1)?.as_str()?);
        hash.update([0]);
        count += 1;
        if count > seen.rows {
            new.push(row.get(0)?);
        } else if count == seen.rows && format!("{:x}", hash.clone().finalize()) != seen.check {
            return Ok(None);
        }
    }
    if count < seen.rows {
        return Ok(None);
    }
    *seen = Seen {
        rows: count,
        check: format!("{:x}", hash.finalize()),
    };
    Ok(Some(new))
}
