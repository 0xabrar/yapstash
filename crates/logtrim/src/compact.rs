use crate::delete::{self, OPENCODE_DATABASE};
use anyhow::{ensure, Context, Result};
use extract::database::Database;
use rusqlite::{Connection, ErrorCode, OpenFlags};
use std::{
    collections::HashSet,
    ffi::CString,
    fs, io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    process,
    time::Duration,
};

#[derive(Debug, Default)]
pub struct Compacted {
    pub busy: Option<String>,
    pub database: Option<(u64, u64)>,
    pub snapshots: Vec<(String, u64)>,
    pub notes: Vec<String>,
    pub failed: Vec<String>,
}

pub struct Machine {
    pub processes: PathBuf,
    pub free: fn(&Path) -> Result<u64>,
}

impl Machine {
    pub fn this() -> Self {
        Self {
            processes: "/proc".into(),
            free: free_space,
        }
    }
}

pub fn report(home: &Path, machine: &Machine) -> Result<Compacted> {
    let mut done = Compacted::default();
    let Some(path) = find_database(home)? else {
        return Ok(done);
    };
    done.busy = used_by(machine, &path)?;
    let database = Database::at(path.clone())?.context("OpenCode's database is gone")?;
    database.read(|db| {
        done.snapshots = unused_snapshots(db, &path, &mut done.notes)?;
        let before = size(&path)?;
        let space = Space::of(db)?;
        let removed: u64 = done.snapshots.iter().map(|(_, bytes)| bytes).sum();
        let room = (machine.free)(folder(&path))? + removed;
        let frees = match space.free_page_bytes > 0 && space.fits(room, &mut done.notes) {
            true => space.free_page_bytes,
            false => 0,
        };
        done.database = Some((before, before.saturating_sub(frees)));
        Ok(())
    })?;
    Ok(done)
}

pub fn run(home: &Path, machine: &Machine) -> Result<Compacted> {
    let mut done = Compacted::default();
    let Some(path) = find_database(home)? else {
        return Ok(done);
    };
    done.busy = used_by(machine, &path)?;
    if done.busy.is_some() {
        return Ok(done);
    }
    let before = size(&path)?;
    let Some(db) = lock(&path)? else {
        done.busy = Some("another program has its database open".into());
        return Ok(done);
    };
    check(&db).context("OpenCode's database is damaged, so nothing was changed")?;

    for (project, bytes) in unused_snapshots(&db, &path, &mut done.notes)? {
        match fs::remove_dir_all(snapshots(&path).join(&project)) {
            Ok(()) => done.snapshots.push((project, bytes)),
            Err(e) => done
                .failed
                .push(format!("the snapshots of project {project}: {e}")),
        }
    }

    let space = Space::of(&db)?;
    if space.free_page_bytes > 0 && space.fits((machine.free)(folder(&path))?, &mut done.notes) {
        // In this mode the new content goes into a file beside the database first, so the database
        // can be read whenever this is killed.
        db.execute_batch("PRAGMA journal_mode=WAL; VACUUM")
            .context("OpenCode's database could not be compacted and is as it was")?;
        check(&db).context("OpenCode's database is damaged after it was compacted")?;
    }
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
    drop(db);
    done.database = Some((before, size(&path)?));
    Ok(done)
}

fn find_database(home: &Path) -> Result<Option<PathBuf>> {
    let path = home.join(OPENCODE_DATABASE);
    Ok(path.try_exists()?.then_some(path))
}

pub fn folder(database: &Path) -> &Path {
    database.parent().unwrap_or(Path::new("."))
}

fn snapshots(database: &Path) -> PathBuf {
    folder(database).join("snapshot")
}

fn size(database: &Path) -> Result<u64> {
    let mut bytes = database.metadata()?.len();
    for end in ["-wal", "-journal"] {
        let mut beside = database.as_os_str().to_owned();
        beside.push(end);
        match fs::metadata(beside) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            file => bytes += file?.len(),
        }
    }
    Ok(bytes)
}

/// SQLite gives out its exclusive lock only when no other connection is in the way. In the WAL
/// mode every connection is in the way, also an idle one. In the other modes an idle connection
/// goes unnoticed, so the open files of all processes are looked at too. The files of another
/// user's processes can't be looked at.
fn used_by(machine: &Machine, database: &Path) -> Result<Option<String>> {
    let file = database.metadata()?;
    let processes = fs::read_dir(&machine.processes)
        .context("the running processes can't be listed, and one of them may be OpenCode")?;
    for process in processes {
        let process = process?;
        let name = process.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        if pid == process::id() {
            continue;
        }
        // Any of this can be missing, when the process ends meanwhile.
        let name = fs::read_to_string(process.path().join("comm")).unwrap_or_default();
        let name = name.trim_end();
        if name.starts_with("opencode") {
            return Ok(Some(format!("it is running (process {pid})")));
        }
        let open = fs::read_dir(process.path().join("fd"));
        let mut open = open.into_iter().flatten().flatten();
        let same = |m: fs::Metadata| (m.dev(), m.ino()) == (file.dev(), file.ino());
        if open.any(|f| fs::metadata(f.path()).is_ok_and(same)) {
            return Ok(Some(format!(
                "{name} (process {pid}) has its database open"
            )));
        }
    }
    Ok(None)
}

fn lock(path: &Path) -> Result<Option<Connection>> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .with_context(|| format!("cannot open {}", path.display()))?;
    db.busy_timeout(Duration::ZERO)?;
    match db.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE; COMMIT") {
        Ok(()) => Ok(Some(db)),
        Err(e) if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => Ok(None),
        Err(e) => Err(e).with_context(|| format!("cannot open {}", path.display())),
    }
}

fn check(db: &Connection) -> Result<()> {
    let mut found = db.prepare("PRAGMA integrity_check(5)")?;
    let found = found.query_map([], |r| r.get(0))?;
    let found: Vec<String> = found.collect::<rusqlite::Result<_>>()?;
    ensure!(found == ["ok"], "{}", found.join("; "));
    Ok(())
}

struct Space {
    used: u64,
    free_page_bytes: u64,
}

impl Space {
    fn of(db: &Connection) -> Result<Self> {
        let number = |pragma| db.pragma_query_value(None, pragma, |r| r.get::<_, i64>(0));
        let page = number("page_size")?;
        let free_page_bytes = number("freelist_count")? * page;
        Ok(Self {
            used: (number("page_count")? * page - free_page_bytes) as u64,
            free_page_bytes: free_page_bytes as u64,
        })
    }

    /// `VACUUM` writes all content twice before it makes the database smaller: to a temporary
    /// file, and to the file beside the database. Each page there takes a little more.
    fn fits(&self, room: u64, notes: &mut Vec<String>) -> bool {
        let needed = self.used * 2 + self.used / 10;
        let fits = room >= needed;
        if !fits {
            notes.push(format!(
                "OpenCode's database stays as it is, because compacting it needs {:.1} MB of free \
                 disk space and there are {:.1} MB",
                needed as f64 / 1e6,
                room as f64 / 1e6
            ));
        }
        fits
    }
}

fn unused_snapshots(
    db: &Connection,
    database: &Path,
    notes: &mut Vec<String>,
) -> Result<Vec<(String, u64)>> {
    let all = snapshots(database);
    if !delete::is_folder(&all) {
        return Ok(vec![]);
    }
    if let Some(other) = other_database(database)? {
        notes.push(format!(
            "the undo snapshots stay, because {other} may have sessions that use them"
        ));
        return Ok(vec![]);
    }
    // OpenCode's earlier table can still have sessions. They aren't saved, so their undo files stay.
    let mut tables = db.prepare(
        "SELECT 'SELECT project_id FROM ' || name FROM sqlite_master
         WHERE type = 'table' AND name IN ('session', 'session_v2')",
    )?;
    let tables = tables.query_map([], |r| r.get(0))?;
    let tables: Vec<String> = tables.collect::<rusqlite::Result<_>>()?;
    ensure!(!tables.is_empty(), "it has no table of sessions");
    let mut used = db.prepare(&tables.join(" UNION "))?;
    let used = used.query_map([], |r| r.get(0))?;
    let used: HashSet<String> = used.collect::<rusqlite::Result<_>>()?;
    let mut unused = vec![];
    for project in fs::read_dir(&all)? {
        let project = project?;
        let Ok(name) = project.file_name().into_string() else {
            continue;
        };
        if !delete::is_folder(&project.path()) || used.contains(&name) {
            continue;
        }
        let mut bytes = 0;
        delete::walk(&project.path(), &mut |file| {
            bytes += file.symlink_metadata().map_or(0, |m| m.blocks() * 512);
        })?;
        unused.push((name, bytes));
    }
    unused.sort();
    Ok(unused)
}

fn other_database(database: &Path) -> Result<Option<String>> {
    for file in fs::read_dir(folder(database))? {
        let name = file?.file_name().to_string_lossy().into_owned();
        if name.starts_with("opencode-") && name.ends_with(".db") {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

fn free_space(folder: &Path) -> Result<u64> {
    let path = CString::new(folder.as_os_str().as_bytes())?;
    // SAFETY: `path` ends with a zero byte, and `about` is written only by the call that it is
    // passed to. All zeros is a valid value for it.
    let about = unsafe {
        let mut about: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut about) != 0 {
            return Err(io::Error::last_os_error())
                .with_context(|| format!("the free space for {} is unknown", folder.display()));
        }
        about
    };
    Ok(about.f_bavail * about.f_frsize)
}

#[cfg(test)]
#[path = "compact_tests.rs"]
mod tests;
