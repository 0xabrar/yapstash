use super::*;
use std::{
    collections::BTreeMap,
    fs::File,
    os::unix::fs::symlink,
    process::{Command, Stdio},
};

struct World {
    dir: tempfile::TempDir,
    machine: Machine,
}

type Rows = Vec<(i64, String, String)>;

impl World {
    fn new(mode: &str) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let processes = dir.path().join("processes");
        fs::create_dir(&processes)?;
        let world = Self {
            dir,
            machine: Machine {
                processes,
                free: |_| Ok(1 << 40),
            },
        };
        fs::create_dir_all(folder(&world.database()))?;
        fs::write(world.home().join(".logtrim-test"), "")?;
        let db = Connection::open(world.database())?;
        db.execute_batch(&format!(
            "PRAGMA journal_mode={mode};
             CREATE TABLE session_v2 (id TEXT PRIMARY KEY, project_id TEXT NOT NULL);
             CREATE TABLE session (id TEXT PRIMARY KEY, project_id TEXT NOT NULL);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, data TEXT);
             INSERT INTO session_v2 VALUES ('ses_1', 'new');
             INSERT INTO session VALUES ('ses_2', 'old');
             WITH RECURSIVE n(i) AS (SELECT 1 UNION SELECT i + 1 FROM n WHERE i < 600)
             INSERT INTO session_message SELECT 'msg_' || (i * 7 % 601), hex(zeroblob(2000)) FROM n;
             DELETE FROM session_message WHERE rowid % 6 > 0;"
        ))?;
        Ok(world)
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn database(&self) -> PathBuf {
        self.home().join(OPENCODE_DATABASE)
    }

    fn snapshot(&self, project: &str) -> Result<PathBuf> {
        let folder = snapshots(&self.database()).join(project);
        let objects = folder.join("1f2e/objects/ab");
        fs::create_dir_all(&objects)?;
        let object = objects.join("cdef");
        fs::write(&object, vec![7; 5000])?;
        let mut rights = object.metadata()?.permissions();
        rights.set_readonly(true);
        fs::set_permissions(object, rights)?;
        Ok(folder)
    }

    fn run(&self) -> Result<Compacted> {
        run(&self.home(), &self.machine)
    }

    fn report(&self) -> Result<Compacted> {
        report(&self.home(), &self.machine)
    }

    fn rows(&self) -> Result<Rows> {
        let db = Connection::open_with_flags(self.database(), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        check(&db)?;
        let mut rows = db.prepare("SELECT rowid, id, data FROM session_message ORDER BY rowid")?;
        let rows = rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn files_except_shm(&self) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
        let mut found = BTreeMap::new();
        delete::walk(&self.home(), &mut |path| {
            if !path.to_string_lossy().ends_with("-shm") {
                found.insert(path.into(), fs::read(path).unwrap());
            }
        })?;
        Ok(found)
    }
}

fn projects(done: &Compacted) -> Vec<&str> {
    done.snapshots.iter().map(|(p, _)| &**p).collect()
}

#[test]
fn the_database_gets_smaller_and_unused_snapshots_go() -> Result<()> {
    for mode in ["WAL", "DELETE"] {
        let world = World::new(mode)?;
        let used = [world.snapshot("new")?, world.snapshot("old")?];
        let unused = [world.snapshot("gone")?, world.snapshot("global")?];
        let (rows, files) = (world.rows()?, world.files_except_shm()?);

        let report = world.report()?;
        assert_eq!(world.files_except_shm()?, files);
        assert_eq!(report.busy, None);
        assert_eq!(projects(&report), ["global", "gone"]);
        assert!(report.snapshots.iter().all(|(_, bytes)| *bytes >= 5000));
        let (before, expected) = report.database.unwrap();
        assert_eq!(before, size(&world.database())?);

        let done = world.run()?;
        let after = size(&world.database())?;
        assert_eq!(done.database, Some((before, after)));
        assert!(after <= expected && expected < before / 2, "{report:?}");
        assert_eq!(done.snapshots, report.snapshots);
        assert!(done.notes.is_empty() && done.failed.is_empty());
        assert!(used.iter().all(|f| f.join("1f2e/objects/ab/cdef").exists()));
        assert!(!unused.iter().any(|f| f.exists()));
        assert_eq!(world.rows()?, rows);

        let again = world.run()?;
        assert_eq!(again.database, Some((after, after)));
        assert!(again.snapshots.is_empty());
    }
    Ok(())
}

#[test]
fn either_table_of_sessions_can_be_missing() -> Result<()> {
    for (missing, left) in [("session", "new"), ("session_v2", "old")] {
        let world = World::new("WAL")?;
        let used = world.snapshot(left)?;
        let unused = world.snapshot("gone")?;
        Connection::open(world.database())?.execute_batch(&format!("DROP TABLE {missing}"))?;
        assert_eq!(projects(&world.report()?), ["gone"]);
        assert_eq!(projects(&world.run()?), ["gone"]);
        assert!(used.exists() && !unused.exists());
    }
    let world = World::new("WAL")?;
    let snapshot = world.snapshot("new")?;
    Connection::open(world.database())?
        .execute_batch("DROP TABLE session; DROP TABLE session_v2")?;
    assert!(world.run().is_err() && snapshot.exists());
    Ok(())
}

#[test]
fn nothing_happens_while_the_database_is_open_elsewhere() -> Result<()> {
    let world = World::new("WAL")?;
    world.snapshot("gone")?;
    let other = Connection::open(world.database())?;
    other.query_row("SELECT count(*) FROM session", [], |_| Ok(()))?;
    let files = world.files_except_shm()?;
    let done = world.run()?;
    assert!(done.busy.is_some() && done.database.is_none() && done.snapshots.is_empty());
    assert_eq!(world.files_except_shm()?, files);
    other.execute("INSERT INTO session VALUES ('ses_3', 'gone')", [])?;
    drop(other);
    let done = world.run()?;
    assert!(done.busy.is_none() && done.database.is_some() && done.snapshots.is_empty());
    Ok(())
}

#[test]
fn a_connection_that_sqlite_does_not_notice_is_found_too() -> Result<()> {
    let world = World::new("DELETE")?;
    world.snapshot("gone")?;
    let files = world.files_except_shm()?;
    let mut other = Command::new("sleep")
        .arg("60")
        .stdin(Stdio::from(File::open(world.database())?))
        .spawn()?;
    let process = other.id().to_string();
    symlink(
        Path::new("/proc").join(&process),
        world.machine.processes.join(&process),
    )?;
    let (report, done) = (world.report(), world.run());
    other.kill()?;
    other.wait()?;
    let (report, done) = (report?, done?);
    let why = format!("(process {}) has its database open", other.id());
    assert!(done.busy.as_ref().is_some_and(|b| b.ends_with(&why)));
    assert!(done.database.is_none() && done.snapshots.is_empty());
    assert_eq!(world.files_except_shm()?, files);
    assert_eq!(report.busy, done.busy);
    assert_eq!(projects(&report), ["gone"]);
    Ok(())
}

#[test]
fn nothing_happens_while_opencode_runs() -> Result<()> {
    let mut world = World::new("WAL")?;
    world.snapshot("gone")?;
    let process = world.machine.processes.join("4194999");
    fs::create_dir(&process)?;
    fs::write(process.join("comm"), "opencode\n")?;
    let files = world.files_except_shm()?;
    let done = world.run()?;
    let why = "it is running (process 4194999)";
    assert_eq!(done.busy.as_deref(), Some(why));
    assert_eq!(world.files_except_shm()?, files);

    fs::write(process.join("comm"), "bash\n")?;
    assert_eq!(world.run()?.busy, None);
    world.machine.processes = world.dir.path().join("missing");
    assert!(world.run().is_err());
    Ok(())
}

#[test]
fn without_enough_room_only_the_snapshots_go() -> Result<()> {
    let mut world = World::new("WAL")?;
    let gone = world.snapshot("gone")?;
    world.machine.free = |_| Ok(100_000);
    let (before, _) = world.report()?.database.unwrap();
    let done = world.run()?;
    assert_eq!(done.database, Some((before, before)));
    assert!(done.notes[0].contains("needs"), "{:?}", done.notes);
    assert!(done.failed.is_empty() && !gone.exists());
    Ok(())
}

#[test]
fn a_damaged_database_is_left_as_it_is() -> Result<()> {
    let world = World::new("DELETE")?;
    world.snapshot("gone")?;
    let db = Connection::open(world.database())?;
    let root = "SELECT rootpage FROM sqlite_master WHERE name = 'session_message'";
    let page: usize = db.query_row(root, [], |r| r.get(0))?;
    drop(db);
    let mut bytes = fs::read(world.database())?;
    bytes[(page - 1) * 4096..][..100].fill(0x55);
    fs::write(world.database(), bytes)?;
    let files = world.files_except_shm()?;
    let error = format!("{:#}", world.run().unwrap_err());
    assert!(error.contains("damaged"), "{error}");
    assert_eq!(world.files_except_shm()?, files);
    Ok(())
}

#[test]
fn snapshots_stay_when_it_is_not_known_whether_they_are_used() -> Result<()> {
    let world = World::new("WAL")?;
    let gone = world.snapshot("gone")?;
    let beta = world.database().with_file_name("opencode-mine.db");
    fs::write(&beta, "")?;
    let done = world.run()?;
    assert!(done.notes[0].contains("opencode-mine.db") && gone.exists());
    let (before, after) = done.database.unwrap();
    assert!(after < before);

    fs::remove_file(beta)?;
    fs::remove_file(world.database())?;
    for done in [world.run()?, world.report()?] {
        assert!(done.database.is_none() && done.snapshots.is_empty());
    }
    assert!(gone.exists());
    Ok(())
}

#[test]
fn what_is_not_a_snapshot_folder_is_left_alone() -> Result<()> {
    let world = World::new("WAL")?;
    let gone = world.snapshot("gone")?;
    let outside = world.dir.path().join("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("file"), "Stays")?;
    symlink(&outside, gone.join("link"))?;
    symlink(&outside, snapshots(&world.database()).join("linked"))?;
    fs::write(snapshots(&world.database()).join("file"), "Stays")?;
    assert_eq!(projects(&world.run()?), ["gone"]);
    assert!(!gone.exists() && outside.join("file").exists());
    assert!(snapshots(&world.database()).join("linked").exists());
    assert!(snapshots(&world.database()).join("file").exists());
    Ok(())
}

#[test]
fn a_run_that_was_killed_before_the_last_step_is_finished() -> Result<()> {
    let world = World::new("WAL")?;
    let rows = world.rows()?;
    let copy = world.dir.path().join("copy");
    fs::copy(world.database(), &copy)?;
    let db = Connection::open(&copy)?;
    db.execute_batch("PRAGMA wal_autocheckpoint=0; VACUUM")?;
    let wal = |path: &Path| PathBuf::from(format!("{}-wal", path.display()));
    fs::copy(&copy, world.database())?;
    fs::copy(wal(&copy), wal(&world.database()))?;
    drop(db);

    assert_eq!(world.rows()?, rows);
    let (before, after) = world.run()?.database.unwrap();
    assert!(after < before / 2 && !wal(&world.database()).exists());
    assert_eq!(after, size(&world.database())?);
    assert_eq!(world.rows()?, rows);
    Ok(())
}
