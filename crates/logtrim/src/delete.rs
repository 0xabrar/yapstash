use crate::{config::Sources, finished, t3_server};
use anyhow::{bail, ensure, Context, Result};
use extract::{database::Database, Found};
use regex::Regex;
use rusqlite::{params_from_iter, Connection, OpenFlags, Transaction};
use serde::Deserialize;
use serde_json::Value;
use std::{
    cell::{Cell, OnceCell},
    collections::{BTreeMap, HashMap},
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    os::{
        fd::FromRawFd,
        unix::{fs::FileExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::LazyLock,
    thread,
    time::{Duration, Instant},
};
use store::{App, SourceId};

pub type There = BTreeMap<SourceId, Found>;

pub trait Deleter {
    fn store(&self) -> App;

    fn deleted_together_with(&self, id: &str, there: &There) -> Result<Vec<SourceId>>;

    fn files(&self, _: &str) -> Result<Vec<PathBuf>> {
        Ok(vec![])
    }

    fn size(&self, id: &str) -> Result<u64>;

    fn archive(&self, _: &str, _now: i64) -> Result<()> {
        Ok(())
    }

    /// Fails if this can't delete anything more in this run.
    fn available(&self) -> Result<()> {
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<()>;

    fn finish(&self) -> Result<()> {
        Ok(())
    }
}

/// For one command, which normally takes seconds. A run waits this long once for each program that
/// got stuck, so a chat that started many others gets plenty of time.
const PATIENCE: Duration = Duration::from_secs(600);

/// One of the apps' own programs.
pub struct Program {
    name: OsString,
    patience: Duration,
    stuck: Cell<bool>,
}

const VARIABLES_THAT_OVERRIDE_HOME: [&str; 3] = ["CODEX_HOME", "XDG_DATA_HOME", "T3CODE_HOME"];

impl Program {
    fn new(variable: &str, name: &str) -> Self {
        Self {
            name: env::var_os(variable).unwrap_or(name.into()),
            patience: PATIENCE,
            stuck: Cell::new(false),
        }
    }

    fn available(&self) -> Result<()> {
        ensure!(
            !self.stuck.get(),
            "{} got stuck earlier in this run. The next run tries again",
            self.name.to_string_lossy()
        );
        Ok(())
    }

    pub fn ask(&self, args: &[&str], home: &Path) -> Result<String> {
        self.available()?;
        let name = self.name.to_string_lossy();
        // A pipe stays open while anything that the program started still runs.
        let (stdout, stderr) = (file_in_memory()?, file_in_memory()?);
        let mut command = Command::new(&self.name);
        command
            .args(args)
            .env("HOME", home)
            .current_dir(home)
            .stdin(Stdio::null())
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?)
            .process_group(0);
        for variable in VARIABLES_THAT_OVERRIDE_HOME {
            command.env_remove(variable);
        }
        // In its own group it no longer hears Ctrl-C, so it is told when this process ends.
        // SAFETY: `prctl` can be called between fork and exec, and touches no memory here.
        unsafe {
            command.pre_exec(|| {
                match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM as libc::c_ulong) {
                    0 => Ok(()),
                    _ => Err(io::Error::last_os_error()),
                }
            });
        }
        let mut child = command
            .spawn()
            .with_context(|| format!("cannot run {name}"))?;
        let Some(status) = wait(&mut child, self.patience)? else {
            self.stuck.set(true);
            kill_group(&mut child)?;
            bail!(
                "{name} didn't finish in {} seconds and was stopped. The next run tries again",
                self.patience.as_secs()
            );
        };
        let token_free_output = String::from_utf8_lossy(&written(&stderr)?).into_owned();
        ensure!(
            status.success(),
            "{name} failed ({status}): {}",
            token_free_output.trim()
        );
        Ok(String::from_utf8(written(&stdout)?)?)
    }
}

fn file_in_memory() -> Result<fs::File> {
    // SAFETY: the name ends with a zero byte, and nothing else owns the new descriptor.
    let file = unsafe {
        match libc::memfd_create(c"logtrim".as_ptr(), libc::MFD_CLOEXEC) {
            -1 => return Err(io::Error::last_os_error().into()),
            descriptor => fs::File::from_raw_fd(descriptor),
        }
    };
    Ok(file)
}

/// Leaves the file's position alone, because something that still runs may share it.
fn written(file: &fs::File) -> Result<Vec<u8>> {
    let mut content = vec![0; file.metadata()?.len() as usize];
    file.read_exact_at(&mut content, 0)?;
    Ok(content)
}

fn wait(child: &mut Child, patience: Duration) -> Result<Option<ExitStatus>> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if started.elapsed() >= patience {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Stops the program and what it started, which could still be deleting.
fn kill_group(child: &mut Child) -> Result<()> {
    // SAFETY: this has no effect on memory. The child leads its own group, and its number can't
    // be used again before the `wait` below.
    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
    child.wait()?;
    Ok(())
}

pub fn open(home: &Path) -> Vec<Box<dyn Deleter>> {
    open_with(home, None)
}

pub fn open_for_report(home: &Path) -> Vec<Box<dyn Deleter>> {
    open_with(home, Some(OnceCell::new()))
}

type ReportPaths = OnceCell<HashMap<String, Vec<PathBuf>>>;

fn open_with(home: &Path, report_paths: Option<ReportPaths>) -> Vec<Box<dyn Deleter>> {
    vec![
        Box::new(T3 {
            home: home.into(),
            program: Program::new("LOGTRIM_T3", "t3"),
            sizes: OnceCell::new(),
            antigravity: OnceCell::new(),
        }),
        Box::new(Claude {
            home: home.into(),
            record_sizes: OnceCell::new(),
        }),
        Box::new(Codex {
            home: home.into(),
            program: Program::new("LOGTRIM_CODEX", "codex"),
            report_paths,
            changed: Cell::new(false),
        }),
        Box::new(OpenCode {
            home: home.into(),
            program: Program::new("LOGTRIM_OPENCODE", "opencode"),
            sizes: OnceCell::new(),
        }),
    ]
}

fn is_sample(home: &Path) -> bool {
    home.join(".logtrim-test").is_file()
}

pub fn recover_journals(home: &Path, sources: &Sources) -> Result<()> {
    let sample = is_sample(home);
    if sources.codex {
        recover_journal(&home.join(finished::APP_LIST), false)?;
        if sample {
            if let Some(path) = finished::codex_state(home)? {
                recover_journal(&path, true)?;
            }
        }
    }
    if sources.opencode {
        recover_journal(&home.join(OPENCODE_DATABASE), sample)?;
    }
    if sample && sources.t3 {
        recover_journal(&home.join(T3_DATABASE), true)?;
    }
    Ok(())
}

fn recover_journal(path: &Path, sample: bool) -> Result<()> {
    let mut journal = path.as_os_str().to_owned();
    journal.push("-journal");
    if !Path::new(&journal).is_file() || !path.is_file() {
        return Ok(());
    }
    if sample {
        return change_sample_database(path, |_| Ok(()));
    }

    // A journal can also belong to a live writer. Let SQLite decide if rollback is needed.
    let read = |flags| {
        Connection::open_with_flags(path, flags)?.query_row("PRAGMA schema_version", [], |_| Ok(()))
    };
    if let Err(error) = read(OpenFlags::SQLITE_OPEN_READ_ONLY) {
        if error.sqlite_error().map(|e| e.extended_code)
            != Some(rusqlite::ffi::SQLITE_READONLY_ROLLBACK)
        {
            return Err(error.into());
        }
        read(OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    }
    Ok(())
}

const T3_DATABASE: &str = ".t3/userdata/statev2.sqlite";
pub const OPENCODE_DATABASE: &str = ".local/share/opencode/opencode.db";

const T3_DELETE_TIMEOUT: Duration = Duration::from_secs(30);

struct T3 {
    home: PathBuf,
    program: Program,
    sizes: OnceCell<HashMap<String, u64>>,
    antigravity: OnceCell<HashMap<String, u64>>,
}

const ANTIGRAVITY: &str = ".t3/userdata/providers/antigravity";

const ANTIGRAVITY_SESSIONS: &str = "
    SELECT DISTINCT json_extract(p.payload_json, '$.nativeThreadRef.nativeId')
    FROM orchestration_v2_projection_provider_threads p
    JOIN orchestration_v2_projection_threads t USING (thread_id)
    WHERE p.driver = 'antigravity' AND t.deleted_at IS NULL
      AND json_extract(p.payload_json, '$.nativeThreadRef.nativeId') IS NOT NULL
      AND p.thread_id IN (SELECT value FROM json_each(?1))";

const ANTIGRAVITY_THREADS: &str = "
    SELECT count(*) FROM orchestration_v2_projection_provider_threads p
    JOIN orchestration_v2_projection_threads t USING (thread_id)
    WHERE p.driver = 'antigravity' AND t.deleted_at IS NULL
      AND json_extract(p.payload_json, '$.nativeThreadRef.nativeId') = ?1";

fn antigravity_sessions(db: &Connection, threads: &[String]) -> Result<Vec<String>> {
    chosen(db, ANTIGRAVITY_SESSIONS, &serde_json::to_string(threads)?)
}

/// What Antigravity keeps of one session. T3 removes the same for the sessions it throws away
/// itself, but not when a thread is deleted.
fn antigravity_files(home: &Path, session: &str) -> Result<Vec<PathBuf>> {
    static ID: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").unwrap()
    });
    let setups = match fs::read_dir(home.join(ANTIGRAVITY)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        setups => setups?,
    };
    let mut found = vec![];
    for setup in setups {
        if !ID.is_match(session) {
            break;
        }
        let data = setup?.path().join("antigravity-acp");
        let conversation = data.join("conversations").join(session);
        for end in ["db", "db-wal", "db-shm", "db-journal", "meta"] {
            found.push(conversation.with_extension(end));
        }
        found.push(data.join("brain").join(session));
        found.push(data.join("annotations").join(format!("{session}.pbtxt")));
    }
    found.retain(|path| path.symlink_metadata().is_ok());
    Ok(found)
}

impl T3 {
    fn path(&self) -> PathBuf {
        self.home.join(T3_DATABASE)
    }

    fn ask_t3(&self, id: &str) -> Result<()> {
        let db = Database::at(self.path())?.context("its database is missing")?;
        let thread_and_delegates = db.read(|db| chosen(db, THREAD_AND_DELEGATES, id))?;
        t3_server::delete_thread(&self.home, &self.program, id)?;
        wait_until_marked_deleted(&db, &thread_and_delegates)
    }

    fn delete_from_sample_keeping_schedules(&self, id: &str) -> Result<()> {
        change_sample_database(&self.path(), |tx| {
            let ids = chosen(tx, THREAD_AND_DELEGATES, id)?;
            for column in ["thread_id", "source_thread_id", "target_thread_id"] {
                delete_rows(tx, column, &ids, &["scheduled_tasks"])?;
            }
            Ok(())
        })
    }
}

fn wait_until_marked_deleted(db: &Database, threads: &[String]) -> Result<()> {
    let asked = Instant::now();
    loop {
        let left = db.read(|db| {
            let marks = vec!["?"; threads.len()].join(",");
            let sql = format!(
                "SELECT count(*) FROM orchestration_v2_projection_threads
                     WHERE deleted_at IS NULL AND thread_id IN ({marks})"
            );
            Ok(db.query_row(&sql, params_from_iter(threads), |r| r.get::<_, i64>(0))?)
        })?;
        if left == 0 {
            return Ok(());
        }
        if asked.elapsed() > T3_DELETE_TIMEOUT {
            bail!("T3 Code accepted the delete, but {left} of its threads are still there");
        }
        thread::sleep(Duration::from_millis(200));
    }
}

impl T3 {
    fn antigravity_sizes(&self) -> Result<HashMap<String, u64>> {
        let mut sizes: HashMap<String, u64> = HashMap::new();
        let Some(db) = Database::at(self.path())? else {
            return Ok(sizes);
        };
        let sql = "SELECT thread_id, json_extract(payload_json, '$.nativeThreadRef.nativeId')
                   FROM orchestration_v2_projection_provider_threads
                   WHERE driver = 'antigravity'";
        let ran: Vec<(String, Option<String>)> = db.read(|db| {
            let mut rows = db.prepare(sql)?;
            let rows = rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        for (thread, session) in ran {
            let size = sizes.entry(thread).or_default();
            for path in antigravity_files(&self.home, &session.unwrap_or_default())? {
                match is_folder(&path) {
                    true => walk(&path, &mut |f| *size += f.metadata().map_or(0, |m| m.len()))?,
                    false => *size += file_size(&path)?,
                }
            }
        }
        Ok(sizes)
    }
}

const THREAD_AND_DELEGATES: &str = "
    WITH RECURSIVE started(id) AS (
        SELECT ?1
        UNION SELECT t.thread_id FROM orchestration_v2_projection_context_transfers AS x
        JOIN orchestration_v2_projection_threads AS t ON t.thread_id = x.target_thread_id
        WHERE x.source_thread_id = ?1 AND x.type = 'fork' AND t.deleted_at IS NULL
          AND json_extract(t.payload_json, '$.lineage.sideChat') = 1
        UNION SELECT thread_id FROM orchestration_v2_projection_threads, started
        WHERE json_extract(payload_json, '$.lineage.parentThreadId') = started.id
          AND (json_extract(payload_json, '$.lineage.relationshipToParent') = 'subagent'
               OR json_extract(payload_json, '$.lineage.sideChat') = 1)
    ) SELECT started.id FROM started JOIN orchestration_v2_projection_threads ON thread_id = started.id
      WHERE deleted_at IS NULL";

impl Deleter for T3 {
    fn store(&self) -> App {
        App::T3
    }

    fn available(&self) -> Result<()> {
        self.program.available()
    }

    fn deleted_together_with(&self, id: &str, there: &There) -> Result<Vec<SourceId>> {
        existing(
            App::T3,
            &self.path(),
            |db, id| chosen(db, THREAD_AND_DELEGATES, id),
            id,
            there,
        )
    }

    fn size(&self, id: &str) -> Result<u64> {
        let rows = size(&self.sizes, &self.path(), "thread_id", id)?;
        if self.antigravity.get().is_none() {
            let _ = self.antigravity.set(self.antigravity_sizes()?);
        }
        let files = self.antigravity.get().and_then(|s| s.get(id));
        Ok(rows + files.copied().unwrap_or(0))
    }

    fn delete(&self, id: &str) -> Result<()> {
        let db = Database::at(self.path())?.context("its database is missing")?;
        let sessions =
            db.read(|db| antigravity_sessions(db, &chosen(db, THREAD_AND_DELEGATES, id)?))?;
        if !is_sample(&self.home) {
            self.ask_t3(id)?;
        } else {
            self.delete_from_sample_keeping_schedules(id)?;
        }
        for session in sessions {
            let threads_still_in_session: i64 =
                db.read(|db| Ok(db.query_row(ANTIGRAVITY_THREADS, [&session], |r| r.get(0))?))?;
            for path in antigravity_files(&self.home, &session)? {
                match threads_still_in_session {
                    0 if is_folder(&path) => fs::remove_dir_all(path)?,
                    0 => fs::remove_file(path)?,
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

struct OpenCode {
    home: PathBuf,
    program: Program,
    sizes: OnceCell<HashMap<String, u64>>,
}

impl OpenCode {
    fn path(&self) -> PathBuf {
        self.home.join(OPENCODE_DATABASE)
    }
}

fn sessions(db: &Connection, id: &str) -> Result<Vec<String>> {
    let sql = "WITH RECURSIVE started(id) AS (
            SELECT ?1
            UNION SELECT s.id FROM session_v2 s, started WHERE s.parent_id = started.id
        ) SELECT id FROM started";
    chosen(db, sql, id)
}

impl Deleter for OpenCode {
    fn store(&self) -> App {
        App::OpenCode
    }

    fn available(&self) -> Result<()> {
        self.program.available()
    }

    fn deleted_together_with(&self, id: &str, there: &There) -> Result<Vec<SourceId>> {
        existing(App::OpenCode, &self.path(), sessions, id, there)
    }

    fn size(&self, id: &str) -> Result<u64> {
        size(&self.sizes, &self.path(), "session_id", id)
    }

    fn delete(&self, id: &str) -> Result<()> {
        if !is_sample(&self.home) {
            return self
                .program
                .ask(&["session", "delete", id], &self.home)
                .map(drop);
        }
        change_sample_database(&self.path(), |tx| {
            let ids = sessions(tx, id)?;
            delete_rows(tx, "session_id", &ids, &[])?;
            delete_rows(tx, "aggregate_id", &ids, &[])?;
            delete_from(tx, "session_v2", "id", &ids)
        })
    }
}

struct Codex {
    report_paths: Option<ReportPaths>,
    home: PathBuf,
    program: Program,
    changed: Cell<bool>,
}

/// The ChatGPT app keeps a list of its own, and only hears of what its own Codex archives or
/// deletes. It compares the whole list with Codex's when it starts and finds the date of its
/// last comparison empty. That is how its updates ask for one too.
fn compare_app_list(home: &Path) -> Result<()> {
    let path = home.join(finished::APP_LIST);
    if !path.is_file() {
        return Ok(());
    }
    let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(Duration::from_secs(30))?;
    let sql = "UPDATE local_thread_catalog_sync_state SET last_full_reconciled_at = NULL
               WHERE host_id = 'local'";
    Ok(db.execute(sql, []).map(drop)?)
}

pub fn codex_rollouts(home: &Path, each: &mut dyn FnMut(&Path)) -> Result<()> {
    for folder in ["sessions", "archived_sessions"] {
        walk(&home.join(".codex").join(folder), each)?;
    }
    Ok(())
}

#[derive(Default)]
struct Rollouts {
    files: Vec<PathBuf>,
    revised: bool,
}

fn rollout_stem(path: &Path) -> Option<&str> {
    log_name(path.file_name()?.to_str()?).filter(|s| s.starts_with("rollout-"))
}

fn spawned(db: &Connection, id: &str) -> Result<Vec<String>> {
    if tables_with(db, "child_thread_id")?.is_empty() {
        return Ok(vec![id.into()]);
    }
    let sql = "
        WITH RECURSIVE started(id) AS (
            SELECT ?1
            UNION SELECT child_thread_id FROM thread_spawn_edges, started
            WHERE parent_thread_id = started.id
        ) SELECT id FROM started";
    chosen(db, sql, id)
}

impl Codex {
    fn rollouts(&self, id: &str) -> Result<Rollouts> {
        let mut found = Rollouts::default();
        codex_rollouts(&self.home, &mut |path| {
            if rollout_stem(path).is_some_and(|s| s.ends_with(id)) {
                found.files.push(path.into());
            }
            if let Some(ids) = finished::revision_ids(path) {
                found.revised |= ids.thread == id || ids.rollout == id;
            }
        })?;
        Ok(found)
    }

    fn delete_logs_last(&self, id: &str) -> Result<()> {
        for file in self.files(id)? {
            fs::remove_file(file)?;
        }
        Ok(())
    }

    fn change_row(&self, sql: &str, values: &[&dyn rusqlite::ToSql]) -> Result<()> {
        if let Some(path) = finished::codex_state(&self.home)? {
            change_sample_database(&path, |tx| Ok(tx.execute(sql, values).map(drop)?))?;
        }
        Ok(())
    }
}

impl Deleter for Codex {
    fn store(&self) -> App {
        App::Codex
    }

    fn available(&self) -> Result<()> {
        self.program.available()
    }

    /// `codex delete` takes every chat that this one started with it, also one that isn't saved.
    fn deleted_together_with(&self, id: &str, there: &There) -> Result<Vec<SourceId>> {
        match finished::codex_state(&self.home)? {
            Some(path) => existing(App::Codex, &path, spawned, id, there),
            None => Ok(vec![SourceId::new(App::Codex, id)]),
        }
    }

    fn files(&self, id: &str) -> Result<Vec<PathBuf>> {
        let Rollouts { files, revised } = self.rollouts(id)?;
        ensure!(!revised, "Codex thread {id} has a revision");
        Ok(files)
    }

    fn size(&self, id: &str) -> Result<u64> {
        const ID_LEN: usize = 36;
        let Some(paths) = self.report_paths.as_ref().filter(|_| id.len() == ID_LEN) else {
            return self.rollouts(id)?.files.iter().map(|f| file_size(f)).sum();
        };
        if paths.get().is_none() {
            let mut found: HashMap<String, Vec<PathBuf>> = HashMap::new();
            codex_rollouts(&self.home, &mut |path| {
                let key = rollout_stem(path).and_then(|s| s.get(s.len().checked_sub(ID_LEN)?..));
                if let Some(key) = key {
                    found.entry(key.into()).or_default().push(path.into());
                }
            })?;
            let _ = paths.set(found);
        }
        let Some(files) = paths.get().and_then(|p| p.get(id)) else {
            return Ok(0);
        };
        files.iter().map(|f| file_size(f)).sum()
    }

    fn archive(&self, id: &str, now: i64) -> Result<()> {
        self.changed.set(true);
        if !is_sample(&self.home) {
            return self.program.ask(&["archive", id], &self.home).map(drop);
        }
        let archive = self.home.join(".codex/archived_sessions");
        fs::create_dir_all(&archive)?;
        for file in self.files(id)? {
            let to = archive.join(file.file_name().context("a log without a name")?);
            if file != to {
                fs::rename(&file, &to)?;
            }
            self.change_row(
                "UPDATE threads SET archived = 1, archived_at = ?1, rollout_path = ?2
                 WHERE id = ?3",
                &[&(now / 1000), &to.to_string_lossy(), &id],
            )?;
        }
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<()> {
        self.changed.set(true);
        if is_sample(&self.home) {
            let ids = match finished::codex_state(&self.home)? {
                Some(path) => spawned(&Connection::open(path)?, id)?,
                None => vec![id.into()],
            };
            for id in &ids {
                self.change_row("DELETE FROM threads WHERE id = ?1", &[id])?;
                self.delete_logs_last(id)?;
            }
        } else {
            self.program.ask(&["delete", "--force", id], &self.home)?;
        }
        // `codex delete` leaves this to us.
        remove_empty(&self.home.join(".codex/visualizations"), id)
    }

    fn finish(&self) -> Result<()> {
        if !self.changed.get() {
            return Ok(());
        }
        compare_app_list(&self.home)
            .context("the ChatGPT app can't be asked to compare its list with Codex's")
    }
}

pub fn no_claude_side_folder(log: &Path, id: &str) -> Result<bool> {
    let projects = log
        .ancestors()
        .nth(2)
        .context("missing Claude projects folder")?;
    for entry in fs::read_dir(projects)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        match entry.path().join(id).symlink_metadata() {
            Ok(_) => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(true)
}

struct Claude {
    home: PathBuf,
    record_sizes: OnceCell<HashMap<String, u64>>,
}

impl Claude {
    fn side_folders(&self, session: &str) -> Result<Vec<PathBuf>> {
        let projects = self.projects()?.into_iter();
        Ok(projects
            .map(|p| p.join(session))
            .filter(|p| is_folder(p))
            .collect())
    }

    fn projects(&self) -> Result<Vec<PathBuf>> {
        let all = fs::read_dir(self.home.join(".claude/projects"))?;
        let all = all.map(|p| Ok(p?.path())).collect::<Result<Vec<_>>>()?;
        Ok(all.into_iter().filter(|p| is_folder(p)).collect())
    }

    fn records(&self) -> Result<Vec<(String, PathBuf)>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Record {
            cli_session_id: Option<String>,
        }
        let mut found = vec![];
        for path in finished::records(&self.home)? {
            let record: Record = serde_json::from_slice(&fs::read(&path)?)
                .with_context(|| format!("cannot read {}", path.display()))?;
            found.extend(record.cli_session_id.map(|id| (id, path)));
        }
        Ok(found)
    }
}

impl Deleter for Claude {
    fn store(&self) -> App {
        App::Claude
    }

    fn deleted_together_with(&self, id: &str, there: &There) -> Result<Vec<SourceId>> {
        let session = finished::session(id);
        let all = there.keys().filter(|s| s.store == App::Claude);
        Ok(all
            .filter(|s| finished::session(&s.id) == session)
            .cloned()
            .collect())
    }

    fn files(&self, id: &str) -> Result<Vec<PathBuf>> {
        let mut found = vec![];
        let is_log = |path: &Path, name: &str| {
            let stem = path.file_name().and_then(|n| log_name(n.to_str()?));
            stem == Some(name)
        };
        match id.split_once('@') {
            Some((agent, session)) => {
                for folder in self.side_folders(session)? {
                    walk(&folder, &mut |path| {
                        if is_log(path, agent) {
                            found.push(path.into());
                        }
                    })?;
                }
            }
            None => {
                for project in self.projects()? {
                    let names = [format!("{id}.jsonl"), format!("{id}.jsonl.zst")];
                    found.extend(
                        names
                            .map(|n| project.join(n))
                            .into_iter()
                            .filter(|p| p.is_file()),
                    );
                }
            }
        }
        Ok(found)
    }

    fn size(&self, id: &str) -> Result<u64> {
        let own: u64 = self
            .files(id)?
            .iter()
            .map(|f| file_size(f))
            .sum::<Result<_>>()?;
        if id.contains('@') {
            return Ok(own);
        }
        let mut beside = 0;
        for folder in self.side_folders(id)? {
            walk(&folder, &mut |path| {
                if !is_subagent_log(path) {
                    beside += path.metadata().map_or(0, |m| m.len());
                }
            })?;
        }
        if self.record_sizes.get().is_none() {
            let mut sizes = HashMap::new();
            for (session, record) in self.records()? {
                *sizes.entry(session).or_default() += file_size(&record)?;
            }
            let _ = self.record_sizes.set(sizes);
        }
        let record = self.record_sizes.get().and_then(|s| s.get(id));
        Ok(own + beside + record.copied().unwrap_or(0))
    }

    fn archive(&self, id: &str, _: i64) -> Result<()> {
        for (_, record) in self.records()?.into_iter().filter(|(s, _)| s == id) {
            mark_archived(&record)
                .with_context(|| format!("cannot change {}", record.display()))?;
        }
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<()> {
        let session = finished::session(id);
        self.delete_everything_but_logs(session)?;
        for file in self.files(session)? {
            fs::remove_file(file)?;
        }
        Ok(())
    }
}

impl Claude {
    fn delete_everything_but_logs(&self, session: &str) -> Result<()> {
        let records = self.records()?;
        for folder in self.side_folders(session)? {
            fs::remove_dir_all(folder)?;
        }
        for (_, record) in records.into_iter().filter(|(id, _)| id == session) {
            fs::remove_file(record)?;
        }
        Ok(())
    }
}

fn is_subagent_log(path: &Path) -> bool {
    let is_log = path
        .file_name()
        .and_then(|n| log_name(n.to_str()?))
        .is_some();
    is_log && path.iter().any(|p| p == "subagents")
}

fn mark_archived(record: &Path) -> Result<()> {
    let before = fs::read_to_string(record)?;
    let mut wanted: Value = serde_json::from_str(&before)?;
    if wanted["isArchived"] == true {
        return Ok(());
    }
    ensure!(
        wanted["lineageDetached"] != true || wanted["spawnedFrom"]["btw"] != true,
        "side question is detached"
    );
    wanted["isArchived"] = true.into();
    let after = set_only_top_level_is_archived(&before, &wanted)
        .context("it doesn't say whether it is archived")?;
    replace_atomically(record, &after)
}

fn set_only_top_level_is_archived(before: &str, wanted: &Value) -> Option<String> {
    static OPEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""isArchived"\s*:\s*false"#).unwrap());
    OPEN.find_iter(before).find_map(|found| {
        let (start, end) = (&before[..found.start()], &before[found.end()..]);
        let after = format!("{start}\"isArchived\":true{end}");
        (serde_json::from_str::<Value>(&after).ok()? == *wanted).then_some(after)
    })
}

fn replace_atomically(record: &Path, text: &str) -> Result<()> {
    let temporary = record.with_extension("json.logtrim");
    let mut file = fs::File::create(&temporary)?;
    file.set_permissions(record.metadata()?.permissions())?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    Ok(fs::rename(temporary, record)?)
}

pub(super) fn log_name(name: &str) -> Option<&str> {
    name.strip_suffix(".zst")
        .unwrap_or(name)
        .strip_suffix(".jsonl")
}

pub fn is_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir())
}

fn file_size(path: &Path) -> Result<u64> {
    Ok(path.metadata()?.len())
}

pub fn walk(folder: &Path, each: &mut dyn FnMut(&Path)) -> Result<()> {
    let files = match fs::read_dir(folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        files => files.with_context(|| format!("cannot read {}", folder.display()))?,
    };
    for file in files {
        let file = file?;
        let kind = file.file_type()?;
        if kind.is_dir() {
            walk(&file.path(), each)?;
        } else if kind.is_file() {
            each(&file.path());
        }
    }
    Ok(())
}

fn remove_empty(folder: &Path, name: &str) -> Result<()> {
    let files = match fs::read_dir(folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        files => files?,
    };
    for file in files {
        let path = file?.path();
        if !is_folder(&path) {
            continue;
        }
        if path.file_name().is_some_and(|n| n == name) {
            if fs::read_dir(&path)?.next().is_none() {
                fs::remove_dir(&path)?;
            }
        } else {
            remove_empty(&path, name)?;
        }
    }
    Ok(())
}

fn existing(
    store: App,
    path: &Path,
    find: fn(&Connection, &str) -> Result<Vec<String>>,
    id: &str,
    there: &There,
) -> Result<Vec<SourceId>> {
    let db = Database::at(path.into())?.context("its database is missing")?;
    let ids = db.read(|db| find(db, id))?;
    let ids = ids.into_iter().map(|id| SourceId::new(store, id));
    let mut known = vec![];
    for source in ids {
        if there.contains_key(&source) {
            known.push(source);
        } else {
            ensure!(
                !matches!(store, App::OpenCode | App::T3),
                "unknown child {source}"
            );
        }
    }
    Ok(known)
}

fn chosen(db: &Connection, sql: &str, id: &str) -> Result<Vec<String>> {
    let mut rows = db.prepare_cached(sql)?;
    let ids = rows.query_map([id], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

fn change_sample_database(path: &Path, f: impl FnOnce(&Transaction) -> Result<()>) -> Result<()> {
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .with_context(|| format!("cannot open {}", path.display()))?;
    db.busy_timeout(Duration::from_secs(30))?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON")?;
    let tx = db.transaction()?;
    f(&tx)?;
    tx.commit()?;
    Ok(db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?)
}

fn tables_with(db: &Connection, column: &str) -> Result<Vec<String>> {
    let mut tables = db.prepare(
        "SELECT m.name FROM sqlite_master m JOIN pragma_table_info(m.name) c
         WHERE m.type = 'table' AND c.name = ?1",
    )?;
    let names = tables.query_map([column], |r| r.get(0))?;
    Ok(names.collect::<rusqlite::Result<_>>()?)
}

fn delete_rows(tx: &Transaction, column: &str, ids: &[String], but: &[&str]) -> Result<()> {
    for table in tables_with(tx, column)? {
        if !but.contains(&&*table) {
            delete_from(tx, &table, column, ids)?;
        }
    }
    Ok(())
}

fn delete_from(tx: &Transaction, table: &str, column: &str, ids: &[String]) -> Result<()> {
    let marks = vec!["?"; ids.len()].join(",");
    let sql = format!("DELETE FROM \"{table}\" WHERE \"{column}\" IN ({marks})");
    tx.execute(&sql, params_from_iter(ids))?;
    Ok(())
}

fn size(
    sizes: &OnceCell<HashMap<String, u64>>,
    path: &Path,
    column: &str,
    id: &str,
) -> Result<u64> {
    if sizes.get().is_none() {
        let mut found: HashMap<String, u64> = HashMap::new();
        if let Some(db) = Database::at(path.into())? {
            db.read(|db| {
                for table in tables_with(db, column)? {
                    let columns: Vec<String> = {
                        let mut names = db.prepare("SELECT name FROM pragma_table_info(?1)")?;
                        let names = names.query_map([&table], |r| r.get(0))?;
                        names.collect::<rusqlite::Result<_>>()?
                    };
                    let lengths: Vec<_> = columns
                        .iter()
                        .map(|c| format!("coalesce(octet_length(\"{c}\"), 0)"))
                        .collect();
                    let mut rows = db.prepare(&format!(
                        "SELECT \"{column}\", sum({}) FROM \"{table}\"
                         WHERE \"{column}\" IS NOT NULL GROUP BY 1",
                        lengths.join(" + ")
                    ))?;
                    let mut rows = rows.query([])?;
                    while let Some(r) = rows.next()? {
                        *found.entry(r.get(0)?).or_default() += r.get::<_, i64>(1)? as u64;
                    }
                }
                Ok(())
            })?;
        }
        let _ = sizes.set(found);
    }
    Ok(sizes.get().and_then(|s| s.get(id)).copied().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(patience: Duration) -> Program {
        Program {
            name: "/bin/sh".into(),
            patience,
            stuck: Cell::new(false),
        }
    }

    #[test]
    fn a_program_is_done_when_it_exits_even_if_it_leaves_another_one_running() -> Result<()> {
        let home = tempfile::tempdir()?;
        let script = "head -c 300000 /dev/zero | tr '\\0' x; sleep 20 & exit 0";
        let started = Instant::now();
        let said = shell(PATIENCE).ask(&["-c", script], home.path())?;
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(said, "x".repeat(300_000));
        Ok(())
    }

    #[test]
    fn a_stuck_program_is_stopped_with_what_it_started_and_not_asked_again() -> Result<()> {
        let home = tempfile::tempdir()?;
        let stuck = shell(Duration::from_secs(3));
        let script = "echo >> asked; sleep 60 & echo $! > child; wait";
        let error = stuck.ask(&["-c", script], home.path()).unwrap_err();
        assert!(error.to_string().contains("didn't finish"), "{error}");
        let child = fs::read_to_string(home.path().join("child"))?;
        let is_gone = || {
            let state = fs::read_to_string(format!("/proc/{}/stat", child.trim()));
            state.map_or(true, |s| s.contains(") Z "))
        };
        let killed = Instant::now();
        while !is_gone() {
            assert!(killed.elapsed() < Duration::from_secs(10), "still running");
            thread::sleep(Duration::from_millis(20));
        }
        assert!(stuck.available().is_err());

        let error = stuck.ask(&["-c", script], home.path()).unwrap_err();
        assert!(error.to_string().contains("got stuck"), "{error}");
        assert_eq!(fs::read_to_string(home.path().join("asked"))?, "\n");
        assert_eq!(
            shell(PATIENCE).ask(&["-c", "echo ok"], home.path())?,
            "ok\n"
        );
        Ok(())
    }

    #[test]
    fn recover_codex_app_list() -> Result<()> {
        recover_after_interruption(finished::APP_LIST)
    }

    #[test]
    fn recover_opencode() -> Result<()> {
        recover_after_interruption(OPENCODE_DATABASE)
    }

    fn copy_interrupted_transaction(path: &Path) -> Result<()> {
        let original = path.with_file_name("original.db");
        let db = Connection::open(&original)?;
        db.execute_batch(
            "CREATE TABLE chats(text);
             INSERT INTO chats VALUES ('saved');
             BEGIN;
             UPDATE chats SET text = 'unfinished';",
        )?;
        db.cache_flush()?;
        fs::copy(&original, path)?;
        fs::copy(
            original.with_extension("db-journal"),
            path.with_extension("db-journal"),
        )?;
        Ok(())
    }

    fn recover_after_interruption(relative: &str) -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join(relative);
        fs::create_dir_all(path.parent().unwrap())?;
        copy_interrupted_transaction(&path)?;
        let read = || {
            let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            db.query_row("SELECT text FROM chats", [], |row| row.get::<_, String>(0))
        };
        assert_eq!(
            read().unwrap_err().sqlite_error_code(),
            Some(rusqlite::ErrorCode::ReadOnly)
        );
        let excluded = Sources {
            codex: relative != finished::APP_LIST,
            opencode: relative != OPENCODE_DATABASE,
            ..Sources::default()
        };
        recover_journals(home.path(), &excluded)?;
        assert!(read().is_err());
        recover_journals(home.path(), &Sources::default())?;
        assert_eq!(read()?, "saved");

        let writer = Connection::open(&path)?;
        let mode: String = writer.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        assert_eq!(mode, "delete");
        writer.execute_batch("BEGIN; UPDATE chats SET text = 'live';")?;
        recover_journals(home.path(), &Sources::default())?;
        assert_eq!(read()?, "saved");
        writer.execute_batch("COMMIT")?;
        assert_eq!(read()?, "live");
        Ok(())
    }
}
