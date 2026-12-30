use crate::{
    body, codec::Codec, App, Chat, Details, Entry, Filter, Finished, Found, Source, SourceId,
    Tokens, SCHEMA,
};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{
    params, params_from_iter, Connection, ErrorCode, OpenFlags, OptionalExtension, Row,
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const CHAT: &str = "SELECT id,app,kind,(SELECT parent FROM chat_links WHERE child=chats.id),title,project,provider,model,started_at,last_at,
    finished_at,finished_how,deleted_at,cached_in,uncached_in,output,git FROM chats";
const SOURCE: &str = "SELECT store,id,chat_id,ref,read_up_to,checked_at,gone_at,
    cached_in,uncached_in,output FROM sources";

const SEARCHABLE: &str = "s.store='t3' AND s.gone_at IS NOT NULL
    AND NOT EXISTS (SELECT 1 FROM sources t
        WHERE t.chat_id=s.chat_id AND t.store='t3' AND t.gone_at IS NULL)";

/// Reads the database as it was when this reader was opened. A save that finishes later
/// stays invisible, so a chat's positions always agree with its text. Threads each open
/// their own.
pub struct Reader {
    pub(crate) db: Connection,
    pub(crate) codec: Codec,
    frozen: Option<(PathBuf, SystemTime)>,
}

pub struct Listing {
    pub id: SourceId,
    pub chat: i64,
    pub gone_at: i64,
}

impl Reader {
    /// Opens an existing database. SQLite itself refuses every write on this connection.
    pub fn open(path: &Path) -> Result<Self> {
        ensure!(path.try_exists()?, "no saved chats at {}", path.display());
        let first = Self::connect(path, "mode=ro");
        let (db, frozen) = match first {
            Ok(db) => (db, None),
            // SQLite coordinates with a writer through files next to the database. Where
            // those can't be made, as in a read-only sandbox, a file with nothing pending
            // can still be read on its own.
            Err(e) if cannot_make_files(&e) && !pending(path)? => {
                let changed = path.metadata()?.modified()?;
                (
                    Self::connect(path, "immutable=1")?,
                    Some((path.into(), changed)),
                )
            }
            Err(e) => return Err(e).context(format!("cannot open {}", path.display())),
        };
        check_schema(&db).with_context(|| path.display().to_string())?;
        Ok(Self {
            codec: Codec::new()?,
            db,
            frozen,
        })
    }

    fn connect(path: &Path, how: &str) -> rusqlite::Result<Connection> {
        let db = Connection::open_with_flags(
            uri(path, how),
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(Duration::from_secs(10))?;
        // The first read fixes what this reader sees.
        db.execute_batch("PRAGMA query_only=ON; BEGIN")?;
        db.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))?;
        Ok(db)
    }

    pub(crate) fn writable(db: Connection) -> Result<Self> {
        Ok(Self {
            codec: Codec::new()?,
            db,
            frozen: None,
        })
    }

    fn unchanged(&self) -> Result<()> {
        if let Some((path, changed)) = &self.frozen {
            ensure!(
                path.metadata()?.modified()? == *changed,
                "the saved chats changed while they were read. Try again"
            );
        }
        Ok(())
    }

    pub fn chats(&self) -> Result<Vec<Chat>> {
        self.chats_among(None)
    }

    /// All chats, or only these.
    pub fn chats_among(&self, ids: Option<&[i64]>) -> Result<Vec<Chat>> {
        let (which, ids) = among("id", ids)?;
        let mut st = self
            .db
            .prepare_cached(&format!("{CHAT} {which} ORDER BY id"))?;
        let chats = st
            .query_map(params_from_iter(ids), chat)?
            .collect::<Result<_, _>>()?;
        self.unchanged()?;
        Ok(chats)
    }

    pub fn side_chats(&self) -> Result<std::collections::HashSet<i64>> {
        let mut query = self
            .db
            .prepare("SELECT child FROM chat_links WHERE kind='side'")?;
        let ids = query
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        self.unchanged()?;
        Ok(ids)
    }

    pub fn chat(&self, id: i64) -> Result<Option<Chat>> {
        let mut st = self.db.prepare_cached(&format!("{CHAT} WHERE id=?"))?;
        let found = st.query_row([id], chat).optional()?;
        self.unchanged()?;
        Ok(found)
    }

    /// Removed T3 threads in chats with no live thread.
    pub fn searchable_listings(
        &self,
        chats: Option<&[i64]>,
        mut visit: impl FnMut(Listing),
    ) -> Result<()> {
        let (which, ids) = among("chat_id", chats)?;
        let mut st = self.db.prepare_cached(&format!(
            "SELECT store,id,chat_id,gone_at FROM (SELECT * FROM sources s WHERE {SEARCHABLE}) {which} ORDER BY chat_id,id"
        ))?;
        let mut query = st.query(params_from_iter(ids))?;
        while let Some(r) = query.next()? {
            visit(Listing {
                id: SourceId::new(r.get(0)?, r.get::<_, String>(1)?),
                chat: r.get(2)?,
                gone_at: r.get(3)?,
            });
        }
        self.unchanged()
    }

    /// The chat that an original is saved in.
    pub fn chat_of(&self, id: &SourceId) -> Result<Option<i64>> {
        let sql = "SELECT chat_id FROM sources WHERE store=? AND id=?";
        let mut st = self.db.prepare_cached(sql)?;
        let chat = st.query_row(params![id.store, id.id], |r| r.get(0));
        Ok(chat.optional()?)
    }

    pub fn first_two_searchable_matches(&self, start: &str) -> Result<Vec<(i64, SourceId)>> {
        let sql = format!(
            "SELECT s.chat_id,s.id FROM sources s WHERE {SEARCHABLE}
            AND s.id>=?1 AND s.id<?1||char(1114111) LIMIT 2"
        );
        let mut st = self.db.prepare_cached(&sql)?;
        let matches = st
            .query_map([start], |row| {
                Ok((
                    row.get(0)?,
                    SourceId::new(App::T3, row.get::<_, String>(1)?),
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        self.unchanged()?;
        Ok(matches)
    }

    /// The chats that these chats started.
    pub fn started_by(&self, chats: &[i64]) -> Result<Vec<i64>> {
        let (which, ids) = among("parent", Some(chats))?;
        let mut st = self
            .db
            .prepare_cached(&format!("SELECT child FROM chat_links {which}"))?;
        let children = st.query_map(params_from_iter(ids), |r| r.get(0))?;
        Ok(children.collect::<rusqlite::Result<_>>()?)
    }

    pub fn has_searchable(&self) -> Result<bool> {
        let sql = format!("SELECT EXISTS(SELECT 1 FROM sources s WHERE {SEARCHABLE})");
        let found = self.db.query_row(&sql, [], |r| r.get(0))?;
        self.unchanged()?;
        Ok(found)
    }

    pub fn searchable_chat_id(&self, id: &SourceId) -> Result<Option<i64>> {
        if id.store != App::T3 {
            return Ok(None);
        }
        let sql = format!("SELECT s.chat_id FROM sources s WHERE s.id=? AND {SEARCHABLE}");
        let mut st = self.db.prepare_cached(&sql)?;
        let chat = st.query_row([&id.id], |r| r.get(0)).optional()?;
        self.unchanged()?;
        Ok(chat)
    }

    pub fn sources(&self) -> Result<Vec<Source>> {
        self.sources_where("ORDER BY chat_id,store,id", params![])
    }

    pub fn sources_of(&self, chat: i64) -> Result<Vec<Source>> {
        self.sources_where("WHERE chat_id=? ORDER BY store,id", params![chat])
    }

    pub fn source(&self, id: &SourceId) -> Result<Option<Source>> {
        let found = self.sources_where("WHERE store=? AND id=?", params![id.store, id.id])?;
        Ok(found.into_iter().next())
    }

    fn sources_where(&self, which: &str, values: &[&dyn rusqlite::ToSql]) -> Result<Vec<Source>> {
        let mut st = self.db.prepare_cached(&format!("{SOURCE} {which}"))?;
        let mut rows = st.query(values)?;
        let mut found = Vec::new();
        while let Some(r) = rows.next()? {
            found.push(Source {
                id: SourceId {
                    store: r.get(0)?,
                    id: r.get(1)?,
                },
                chat: r.get(2)?,
                location: r.get(3)?,
                read_up_to: String::from_utf8(self.codec.unpack(r.get_ref(4)?.as_blob()?)?)?,
                checked_at: r.get(5)?,
                gone_at: r.get(6)?,
                tokens: Tokens {
                    cached_in: r.get(7)?,
                    uncached_in: r.get(8)?,
                    output: r.get(9)?,
                },
            });
        }
        self.unchanged()?;
        Ok(found)
    }

    /// Gives `emit` the saved entries of a chat that the filter accepts, in order, until it
    /// returns false.
    pub fn scan(
        &self,
        chat: i64,
        filter: &Filter,
        emit: impl FnMut(Entry) -> Result<bool>,
    ) -> Result<()> {
        self.scan_found(chat, filter, None, emit)
    }

    /// Like [`Self::scan`], but only with the entries that were found. It opens no other blocks.
    pub fn scan_found(
        &self,
        chat: i64,
        filter: &Filter,
        found: Option<&Found>,
        mut emit: impl FnMut(Entry) -> Result<bool>,
    ) -> Result<()> {
        if let Some(hits) = found {
            self.check_generation(hits.generation)?;
        }
        let scanned = body::scan(&self.db, &self.codec, chat, filter, found, |_, entry| {
            self.unchanged()?;
            emit(entry)
        });
        // A change during the read can look like damage.
        self.unchanged()?;
        scanned
    }

    pub fn saved_at(&self) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row("SELECT saved_at FROM info", [], |r| r.get(0))?)
    }
}

fn among(column: &str, ids: Option<&[i64]>) -> Result<(String, Option<String>)> {
    Ok(match ids {
        Some(ids) => (
            format!("WHERE {column} IN (SELECT value FROM json_each(?))"),
            Some(serde_json::to_string(ids)?),
        ),
        None => (String::new(), None),
    })
}

fn chat(r: &Row) -> rusqlite::Result<Chat> {
    let finished = match (r.get(10)?, r.get(11)?) {
        (Some(at), Some(how)) => Some(Finished { at, how }),
        _ => None,
    };
    Ok(Chat {
        id: r.get(0)?,
        details: Details {
            app: r.get(1)?,
            kind: r.get(2)?,
            started_by: r.get(3)?,
            title: r.get(4)?,
            git: r
                .get::<_, Option<String>>(16)?
                .map(|s| serde_json::from_str(&s))
                .transpose()
                .map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        16,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?
                .unwrap_or_default(),
            project: r.get(5)?,
            provider: r.get(6)?,
            model: r.get(7)?,
            finished,
            tokens: Tokens {
                cached_in: r.get(13)?,
                uncached_in: r.get(14)?,
                output: r.get(15)?,
            },
        },
        started_at: r.get(8)?,
        last_at: r.get(9)?,
        deleted_at: r.get(12)?,
    })
}

pub(crate) fn check_schema(db: &Connection) -> Result<()> {
    let known: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='info')",
        [],
        |r| r.get(0),
    )?;
    ensure!(known, "this is not a database of saved chats");
    let schema: i64 = db.query_row("SELECT schema FROM info", [], |r| r.get(0))?;
    if schema > SCHEMA {
        bail!("written by a newer version (layout {schema}, this one knows {SCHEMA}). Update the program");
    }
    ensure!(
        schema == SCHEMA,
        "made by an older version (layout {schema}, this one knows only {SCHEMA}). Nothing was \
         changed. Keep the file, because it can have the only copy of a chat"
    );
    Ok(())
}

pub(crate) fn uri(path: &Path, how: &str) -> PathBuf {
    let name = path.to_string_lossy();
    let name = name
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23");
    format!("file:{name}?{how}").into()
}

fn cannot_make_files(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(ErrorCode::CannotOpen | ErrorCode::ReadOnly)
    )
}

fn pending(path: &Path) -> Result<bool> {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    match fs::metadata(wal) {
        Ok(m) => Ok(m.len() > 0),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Writer;

    #[test]
    fn the_connection_itself_refuses_writes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("chats.db");
        drop(Writer::open(&path)?);
        for reader in [
            Reader::open(&path)?,
            Reader::writable(Reader::connect(&path, "immutable=1")?)?,
        ] {
            reader.db.execute_batch("PRAGMA query_only=OFF")?;
            for change in [
                "UPDATE info SET saved_at=1",
                "INSERT INTO info(schema,saved_at) VALUES(1,1)",
                "DROP TABLE blocks",
                "CREATE TABLE t(x)",
            ] {
                let error = reader.db.execute_batch(change).unwrap_err();
                assert_eq!(
                    error.sqlite_error_code(),
                    Some(ErrorCode::ReadOnly),
                    "{change}: {error}"
                );
            }
        }
        assert_eq!(Reader::open(&path)?.saved_at()?, None);
        Ok(())
    }
}
