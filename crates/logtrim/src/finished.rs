use anyhow::{Context, Result};
use extract::database::Database;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fmt, fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};
use store::{App, Chat, Finished, Reader, Source, SourceId};

pub struct Family {
    pub chats: Vec<Chat>,
    pub sources: Vec<Source>,
}

impl Family {
    pub fn sources_of(&self, chat: i64) -> impl Iterator<Item = &Source> {
        self.sources.iter().filter(move |s| s.chat == chat)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Keep {
    OpenInT3,
    OutsideT3,
    ClaudeFork,
    StandaloneHistory,
    Running,
    OpenPullRequest,
    Scheduled,
    Pinned,
    Snoozed,
    UnclearLog,
    MissingSession,
    ThreadGone,
    Missing,
    Waiting,
    Excluded,
    OpenInApp,
    TakesOthers,
    CodexHistory,
    Unreadable,
    Unknown,
    Differs,
    News,
    NotDeleted,
    NextRun,
}

impl fmt::Display for Keep {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Keep::OpenInT3 => "not settled or archived in T3 Code",
            Keep::ClaudeFork => "unverified Claude fork from T3 Code",
            Keep::OutsideT3 => "outside T3 Code",
            Keep::StandaloneHistory => "shared Codex history includes a chat outside T3 Code",
            Keep::Running => "something is still running",
            Keep::OpenPullRequest => "has an open pull request",
            Keep::Scheduled => "has a schedule",
            Keep::Pinned => "pinned",
            Keep::Snoozed => "snoozed",
            Keep::MissingSession => "T3 Code did not record a native session ID for a run attempt",
            Keep::UnclearLog => "T3 Code and the saved copy don't agree on which log is behind it",
            Keep::ThreadGone => "its deleted T3 Code thread has no confirmed finish date",
            Keep::Missing => "one of its originals can't be found",
            Keep::Waiting => "still within the retention period",
            Keep::Excluded => "excluded by configuration",
            Keep::OpenInApp => "still open in Claude or Codex",
            Keep::CodexHistory => "Codex history spans multiple logs",
            Keep::TakesOthers => "deleting it would delete a chat that isn't part of it",
            Keep::Unreadable => "one of its originals can't be read",
            Keep::Unknown => "it has words that this version of yapstash can't read",
            Keep::Differs => "the saved copy isn't the same as the originals",
            Keep::News => "something was added while it was being checked",
            Keep::NotDeleted => "deleting it failed",
            Keep::NextRun => "due, but more than this run may delete",
        })
    }
}

pub struct Apps {
    home: PathBuf,
    threads: Option<HashMap<String, Thread>>,
    sides: HashSet<i64>,
    ran_by: HashMap<SourceId, Vec<String>>,
    missing_sessions: HashMap<App, Vec<String>>,
    stamps: HashMap<String, u64>,
    records: HashMap<PathBuf, (Stamp, Record)>,
    codex: HashMap<String, CodexChat>,
    revisions: HashSet<SourceId>,
    forks: HashMap<SourceId, SourceId>,
    headers: HashMap<PathBuf, Stamp>,
    parents: HashMap<String, String>,
    pub history_errors: Vec<String>,
    running: HashSet<String>,
    locks: Vec<String>,
    pub notes: Vec<String>,
}

struct Thread {
    held: Option<Keep>,
    finished: Option<Finished>,
    side: Option<String>,
}

type Stamp = (SystemTime, u64);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    cli_session_id: Option<String>,
    #[serde(default)]
    is_archived: bool,
}

struct CodexChat {
    archived: bool,
    pinned: bool,
    ran_by_codex_exec: bool,
}

impl Apps {
    pub fn read(home: &Path) -> Result<Self> {
        let mut apps = Self {
            home: home.into(),
            threads: None,
            sides: HashSet::new(),
            ran_by: HashMap::new(),
            missing_sessions: HashMap::new(),
            stamps: HashMap::new(),
            records: HashMap::new(),
            codex: HashMap::new(),
            revisions: HashSet::new(),
            forks: HashMap::new(),
            headers: HashMap::new(),
            parents: HashMap::new(),
            history_errors: vec![],
            running: HashSet::new(),
            locks: vec![],
            notes: vec![],
        };
        apps.refresh()?;
        Ok(apps)
    }

    pub fn refresh(&mut self) -> Result<()> {
        (
            self.threads,
            self.ran_by,
            self.stamps,
            self.missing_sessions,
        ) = threads(&self.home)?;
        self.refresh_rest()
    }

    fn refresh_rest(&mut self) -> Result<()> {
        self.read_records()?;
        self.refresh_codex()?;
        self.notes.clear();
        for (app, owners) in &self.missing_sessions {
            self.notes.push(format!(
                "Keeping {app} chat logs because T3 Code omitted a session ID in the run history for {}",
                owners.join(", ")
            ));
        }
        self.running = running(&self.home, &mut self.notes)?;
        self.locks = names(&self.home.join(".codex/thread-writer-locks"))?;
        Ok(())
    }

    pub fn recheck(&mut self, family: &Family) -> Result<()> {
        let mut ids: Vec<&String> = vec![];
        for source in &family.sources {
            match source.id.store {
                App::T3 => ids.push(&source.id.id),
                _ => ids.extend(self.ran_by.get(&source.id).into_iter().flatten()),
            }
        }
        ids.sort();
        ids.dedup();
        if !ids.is_empty() {
            let now = stamps(&self.home, &ids)?;
            let same = |id: &&String| {
                now.get(*id)
                    .is_some_and(|s| self.stamps.get(*id) == Some(s))
            };
            if now.len() != ids.len() || !ids.iter().all(same) {
                return self.refresh();
            }
        }
        self.refresh_rest()
    }

    pub fn refresh_codex(&mut self) -> Result<()> {
        self.codex = codex(&self.home, &mut self.revisions, &mut self.parents)?;
        Ok(())
    }

    pub fn scan_rollouts(&mut self) -> Result<()> {
        let home = self.home.clone();
        crate::delete::codex_rollouts(&home, &mut |path| self.note_rollout(path))?;
        // The native delete also takes spawned threads, even if their first log is gone.
        for id in self.revisions.clone() {
            let mut child = &id.id;
            while let Some(parent) = self.parents.get(child) {
                if !self.revisions.insert(SourceId::new(App::Codex, parent)) {
                    break;
                }
                child = parent;
            }
        }
        Ok(())
    }

    pub fn note_rollout(&mut self, path: &Path) {
        let Some(stem) = path
            .file_name()
            .and_then(|n| crate::delete::log_name(n.to_str()?))
        else {
            return;
        };
        let Some(id) = stem
            .strip_prefix("rollout-")
            .and_then(|s| s.get(s.len().checked_sub(36)?..))
        else {
            return;
        };
        if let Ok(stamp) = path.metadata().and_then(|m| Ok((m.modified()?, m.len()))) {
            if self.headers.get(path) == Some(&stamp) {
                return;
            }
            self.headers.insert(path.to_owned(), stamp);
        }
        if let Some(ids) = revision_ids(path) {
            self.revisions.insert(SourceId::new(App::Codex, ids.thread));
            self.revisions
                .insert(SourceId::new(App::Codex, ids.rollout));
        }
        let meta = match extract::codex_header(path) {
            Ok(Some(meta)) => meta,
            Ok(None) => return,
            Err(e) => {
                self.history_errors
                    .push(format!("cannot read {}: {e:#}", path.display()));
                return;
            }
        };
        let child = SourceId::new(App::Codex, id);
        let payload = &meta["payload"];
        if !payload["id"].is_null() && payload["id"] != id {
            self.revisions.insert(child.clone());
        }
        if payload["source"]["subagent"]["other"] == "guardian" && payload["history_base"].is_null()
        {
            return;
        }
        for spawn in [
            &payload["parent_thread_id"],
            &payload["source"]["subagent"]["thread_spawn"]["parent_thread_id"],
        ] {
            if spawn.is_null() {
                continue;
            }
            let Some(parent) = spawn.as_str().filter(|id| !id.is_empty()) else {
                self.revisions.insert(child.clone());
                continue;
            };
            let previous = self
                .parents
                .entry(child.id.clone())
                .or_insert_with(|| parent.to_owned());
            if previous != parent {
                self.revisions
                    .extend([child.clone(), SourceId::new(App::Codex, parent)]);
            }
        }
        let history = &payload["history_base"];
        let fork = &payload["forked_from_id"];
        if history.is_null() {
            return;
        }
        let Some(base) = history["thread_id"].as_str().filter(|id| !id.is_empty()) else {
            self.revisions.insert(child);
            self.history_errors
                .push(format!("unknown Codex history base in {}", path.display()));
            return;
        };
        let parent = SourceId::new(App::Codex, base);
        if revision_ids(path).is_some()
            || payload["id"] != id
            || fork != base
            || self.forks.get(&child).is_some_and(|old| old != &parent)
        {
            if let Some(other) = fork.as_str() {
                self.revisions.insert(SourceId::new(App::Codex, other));
            }
            self.revisions.extend([child, parent]);
        } else {
            self.forks.insert(child, parent);
        }
    }

    pub fn unclaimed(&self, log: &SourceId) -> bool {
        !self.ran_by.contains_key(log) && !self.missing_sessions.contains_key(&log.store)
    }

    pub fn owns(&self, thread: &SourceId, log: &SourceId) -> bool {
        self.ran_by
            .get(log)
            .is_some_and(|threads| threads.contains(&thread.id))
    }

    pub fn detached_fork(&self, child: &SourceId, base: &SourceId) -> bool {
        self.forks.get(child) == Some(base)
            && self.parents.get(&child.id) != Some(&base.id)
            && !self.codex.contains_key(&base.id)
            && !self.ran_by.contains_key(base)
            && !self.open_in_app(base)
            && !self.revised(base)
    }

    pub fn shared_history(&self, id: &SourceId) -> bool {
        id.store == App::Codex
            && (self.forks.contains_key(id) || self.forks.values().any(|base| base == id))
    }

    /// Codex can delete a whole spawn tree with one command.
    pub fn history_links(&self) -> HashSet<(SourceId, SourceId)> {
        let mut links = HashSet::new();
        if self.forks.is_empty() {
            return links;
        }
        let mut children: HashMap<&String, Vec<&String>> = HashMap::new();
        for (child, parent) in &self.parents {
            children.entry(parent).or_default().push(child);
        }
        let mut pending = vec![];
        for (fork, base) in &self.forks {
            links.insert((fork.clone(), base.clone()));
            pending.extend([&fork.id, &base.id]);
        }
        let mut seen = HashSet::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            if let Some(parent) = self.parents.get(id) {
                links.insert((
                    SourceId::new(App::Codex, id),
                    SourceId::new(App::Codex, parent),
                ));
                pending.push(parent);
            }
            pending.extend(children.remove(id).unwrap_or_default());
        }
        links
    }

    pub fn revised(&self, id: &SourceId) -> bool {
        match id.store {
            App::Codex => !self.history_errors.is_empty() || self.revisions.contains(id),
            App::T3 => self.revisions.iter().any(|log| {
                self.ran_by
                    .get(log)
                    .is_some_and(|threads| threads.contains(&id.id))
            }),
            _ => false,
        }
    }

    pub fn has_t3(&self) -> bool {
        self.threads.is_some()
    }

    fn effective(&self, family: &Family, source: &Source) -> Result<Option<Finished>, Keep> {
        let threads = self.threads.as_ref().ok_or(Keep::Missing)?;
        let mut current = source;
        for _ in 0..family.chats.len() {
            let thread = threads.get(&current.id.id).ok_or(Keep::Missing)?;
            let Some(parent) = &thread.side else {
                return Ok(thread.finished);
            };
            let by = family
                .chats
                .iter()
                .find(|c| c.id == current.chat)
                .and_then(|c| c.details.started_by);
            current = family
                .sources
                .iter()
                .find(|s| s.id.store == App::T3 && s.id.id == *parent && Some(s.chat) == by)
                .ok_or(Keep::UnclearLog)?;
        }
        Err(Keep::UnclearLog)
    }

    pub fn side_finishes(&mut self, db: &Reader, families: &mut [Family]) -> Result<()> {
        let saved = db.side_chats()?;
        self.sides.clear();
        let t3 = Database::at(self.home.join(".t3/userdata/statev2.sqlite"))?;
        for family in families {
            for i in 0..family.chats.len() {
                let chat = &family.chats[i];
                if chat.details.app != App::T3 {
                    continue;
                }
                let live = family.sources_of(chat.id).find(|s| s.id.store == App::T3);
                let finish = if let Some(source) = live {
                    let Some(thread) = self.threads.as_ref().and_then(|t| t.get(&source.id.id))
                    else {
                        continue;
                    };
                    if thread.side.is_none() {
                        continue;
                    }
                    let Ok(finish) = self.effective(family, source) else {
                        continue;
                    };
                    finish
                } else {
                    if !saved.contains(&chat.id) {
                        continue;
                    }
                    let verified = finish_inherited_from_deleted_parent(db, t3.as_ref(), chat)?;
                    if verified.is_none() {
                        family.chats[i].details.finished = None;
                        continue;
                    }
                    verified
                };
                self.sides.insert(chat.id);
                family.chats[i].details.finished = finish;
            }
        }
        Ok(())
    }

    pub fn is_side(&self, chat: &Chat) -> bool {
        self.sides.contains(&chat.id)
    }

    pub fn recheck_sides(&self, db: &Reader, family: &Family) -> Result<bool> {
        for chat in &family.chats {
            if self.is_side(chat) && !family.sources_of(chat.id).any(|s| s.id.store == App::T3) {
                let t3 = Database::at(self.home.join(".t3/userdata/statev2.sqlite"))?;
                if finish_inherited_from_deleted_parent(db, t3.as_ref(), chat)?
                    != chat.details.finished
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    pub fn finished(&self, family: &Family) -> Result<i64, Keep> {
        if family
            .sources
            .iter()
            .any(|s| self.missing_sessions.contains_key(&s.id.store))
        {
            return Err(Keep::MissingSession);
        }
        if !self.history_errors.is_empty()
            && family.sources.iter().any(|s| s.id.store == App::Codex)
        {
            return Err(Keep::Unreadable);
        }
        if family.sources.iter().any(|s| self.revised(&s.id)) {
            return Err(Keep::CodexHistory);
        }
        let mut at = i64::MIN;
        for (n, chat) in family.chats.iter().enumerate() {
            let sources: Vec<_> = family.sources_of(chat.id).collect();
            if let Some(finished) = self.finished_at(family, chat, &sources, n == 0)? {
                at = at.max(finished);
            }
            at = at.max(chat.last_at.unwrap_or(i64::MIN));
        }
        let pinned = |s: &Source| {
            s.id.store == App::Codex && self.codex.get(&s.id.id).is_some_and(|c| c.pinned)
        };
        if family.sources.iter().any(pinned) {
            return Err(Keep::Pinned);
        }
        Ok(at)
    }

    pub fn logs_behind<'a>(&'a self, family: &'a Family) -> impl Iterator<Item = &'a SourceId> {
        let is_own = |thread: &String| {
            let mut own = family.sources.iter().filter(|s| s.id.store == App::T3);
            own.any(|s| s.id.id == *thread)
        };
        let logs = self.ran_by.iter();
        logs.filter(move |(_, by)| by.iter().any(is_own))
            .map(|(log, _)| log)
    }

    fn finished_at(
        &self,
        family: &Family,
        chat: &Chat,
        sources: &[&Source],
        first: bool,
    ) -> Result<Option<i64>, Keep> {
        let mut at = None;
        for source in sources {
            let named;
            let threads = match source.id.store {
                App::T3 => {
                    named = vec![source.id.id.clone()];
                    &named
                }
                _ => match self.ran_by.get(&source.id) {
                    Some(threads) => threads,
                    None => continue,
                },
            };
            for id in threads {
                let known = self.threads.as_ref().and_then(|t| t.get(id));
                let thread = known.ok_or(Keep::Missing)?;
                let source = sources
                    .iter()
                    .find(|s| s.id.store == App::T3 && s.id.id == *id)
                    .ok_or(Keep::UnclearLog)?;
                if let Some(held) = thread.held {
                    return Err(held);
                }
                let effective = self.effective(family, source)?;
                if thread.side.is_some() != self.is_side(chat)
                    || (thread.side.is_some() && effective != chat.details.finished)
                {
                    return Err(Keep::News);
                }
                at = at.max(Some(effective.ok_or(Keep::OpenInT3)?.at));
            }
        }
        if at.is_some() {
            return Ok(at);
        }
        if chat.details.app == App::T3 {
            return chat
                .details
                .finished
                .map(|f| Some(f.at))
                .ok_or(Keep::ThreadGone);
        }
        if !first {
            return Ok(None);
        }
        Err(Keep::OutsideT3)
    }

    pub fn open_in_app(&self, id: &SourceId) -> bool {
        match id.store {
            App::Claude => self.running.contains(session(&id.id)),
            App::Codex => self.locks.iter().any(|name| name.contains(&id.id)),
            _ => false,
        }
    }

    pub fn archived(&self, id: &SourceId) -> Option<bool> {
        match id.store {
            App::Claude => self
                .records
                .values()
                .filter(|(_, r)| r.cli_session_id.as_ref() == Some(&id.id))
                .map(|(_, r)| r.is_archived)
                .reduce(|a, b| a && b),
            App::Codex => self
                .codex
                .get(&id.id)
                .filter(|c| !c.ran_by_codex_exec)
                .map(|c| c.archived),
            _ => None,
        }
    }

    pub fn refresh_archive(&mut self, app: App) -> Result<()> {
        match app {
            App::Claude => self.read_records(),
            App::Codex => self.refresh_codex(),
            _ => Ok(()),
        }
    }

    fn read_records(&mut self) -> Result<()> {
        let mut before = std::mem::take(&mut self.records);
        for path in records(&self.home)? {
            let about = match path.metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                about => about?,
            };
            let stamp = (about.modified()?, about.len());
            let record = match before.remove(&path) {
                Some((old, record)) if old == stamp => record,
                _ => serde_json::from_slice(&fs::read(&path)?)
                    .with_context(|| format!("cannot read {}", path.display()))?,
            };
            self.records.insert(path, (stamp, record));
        }
        Ok(())
    }
}

pub fn session(id: &str) -> &str {
    id.split_once('@').map_or(id, |(_, session)| session)
}

pub fn records(home: &Path) -> Result<Vec<PathBuf>> {
    records_in(&home.join(".config/Claude/claude-code-sessions"))
}

fn records_in(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut found = vec![];
    let files = match fs::read_dir(folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(found),
        files => files.with_context(|| format!("cannot read {}", folder.display()))?,
    };
    for file in files {
        let file = file?;
        let (path, kind) = (file.path(), file.file_type()?);
        let name = file.file_name();
        let name = name.to_string_lossy();
        if kind.is_dir() {
            found.extend(records_in(&path)?);
        } else if kind.is_file() && name.starts_with("local_") && name.ends_with(".json") {
            found.push(path);
        }
    }
    Ok(found)
}

type Threads = (
    Option<HashMap<String, Thread>>,
    HashMap<SourceId, Vec<String>>,
    HashMap<String, u64>,
    HashMap<App, Vec<String>>,
);

fn stamp(r: &rusqlite::Row) -> rusqlite::Result<u64> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    r.get::<_, Option<String>>(1)?.hash(&mut hasher);
    r.get::<_, String>(2)?.hash(&mut hasher);
    for column in 3..=5 {
        r.get::<_, bool>(column)?.hash(&mut hasher);
    }
    Ok(hasher.finish())
}

fn stamps(home: &Path, ids: &[&String]) -> Result<HashMap<String, u64>> {
    let Some(db) = Database::at(home.join(".t3/userdata/statev2.sqlite"))? else {
        return Ok(HashMap::new());
    };
    db.read(|db| {
        let only = format!("{THREADS} AND t.thread_id IN (SELECT value FROM json_each(?1))");
        let mut rows = db.prepare(&only)?;
        let mut rows = rows.query([serde_json::to_string(ids)?])?;
        let mut now = HashMap::new();
        while let Some(r) = rows.next()? {
            now.insert(r.get(0)?, stamp(r)?);
        }
        Ok(now)
    })
}

const THREADS: &str = "SELECT thread_id, archived_at, payload_json,
        EXISTS (SELECT 1 FROM orchestration_v2_projection_runs r
            WHERE r.thread_id = t.thread_id AND status NOT IN
                ('completed', 'cancelled', 'failed', 'interrupted', 'rolled_back'))
        OR EXISTS (SELECT 1 FROM orchestration_v2_projection_subagents s
            WHERE t.thread_id IN (s.thread_id, s.child_thread_id)
            -- One that Antigravity started stays idle when it is done.
            AND (status NOT IN ('completed', 'cancelled', 'failed', 'interrupted', 'idle')
                 OR completion_delivery_state IN ('pending', 'claimed')))
        OR EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_threads p
            WHERE p.thread_id = t.thread_id AND (status NOT IN ('idle', 'not_loaded')
                OR json_array_length(payload_json, '$.pendingBackgroundTasks') > 0)),
        EXISTS (SELECT 1 FROM scheduled_tasks s WHERE s.thread_id = t.thread_id
            AND enabled = 1 AND thread_mode <> 'new_thread'),
        EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_threads p
            WHERE p.thread_id = t.thread_id
            AND json_extract(payload_json, '$.nativeThreadRef.nativeId') IS NOT NULL
            AND json_extract(payload_json, '$.nativeThreadRef.strength') IS NOT 'strong')
     FROM orchestration_v2_projection_threads t WHERE deleted_at IS NULL";

fn threads(home: &Path) -> Result<Threads> {
    let Some(db) = Database::at(home.join(".t3/userdata/statev2.sqlite"))? else {
        return Ok(Threads::default());
    };
    db.read(|db| {
        let mut rows = db.prepare(THREADS)?;
        let mut rows = rows.query([])?;
        let mut all = vec![];
        let mut stamps = HashMap::new();
        while let Some(r) = rows.next()? {
            let id: String = r.get(0)?;
            stamps.insert(id.clone(), stamp(r)?);
            let payload: Value = serde_json::from_str(&r.get::<_, String>(2)?)
                .with_context(|| format!("thread {id}"))?;
            let finished = extract::t3_finished(db, &id, r.get(1)?, &payload)
                .with_context(|| format!("thread {id}"))?;
            let held = [
                (3, Keep::Running),
                (4, Keep::Scheduled),
                (5, Keep::UnclearLog),
            ];
            let mut why = None;
            for (column, keep) in held {
                if why.is_none() && r.get(column)? {
                    why = Some(keep);
                }
            }
            all.push((id, payload, why, finished));
        }
        let open = open_pull_requests(all.iter().map(|(_, payload, ..)| payload));
        let is_open = |url: &str| *open.get(url).unwrap_or(&true);

        let mut threads = HashMap::new();
        for (id, payload, why, finished) in all {
            let held = why.or_else(|| {
                if pull_requests(&payload).any(|(url, _)| is_open(url)) {
                    Some(Keep::OpenPullRequest)
                // T3 shows no pin on a thread that is archived.
                } else if !payload["pinnedAt"].is_null() && payload["archivedAt"].is_null() {
                    Some(Keep::Pinned)
                } else if !payload["snoozedUntil"].is_null() {
                    Some(Keep::Snoozed)
                } else {
                    None
                }
            });
            threads.insert(
                id,
                Thread {
                    held,
                    finished,
                    side: side_parent(&payload).map(str::to_owned),
                },
            );
        }

        let mut missing_sessions: HashMap<App, Vec<String>> = HashMap::new();
        let mut ran_by: HashMap<SourceId, Vec<String>> = HashMap::new();
        let mut rows = db.prepare(&format!(
            "SELECT driver, json_extract(payload_json, '$.nativeThreadRef.nativeId'), thread_id
             FROM orchestration_v2_projection_provider_threads WHERE driver IS NOT NULL
               AND json_extract(payload_json, '$.nativeThreadRef.nativeId') IS NOT NULL
             UNION SELECT driver, session, thread_id FROM ({}) a
             WHERE session IS NOT NULL OR (
                 (json_extract(payload_json, '$.status') = 'completed'
                  OR json_extract(payload_json, '$.startedAt') IS NOT NULL
                  OR json_extract(payload_json, '$.providerTurnId') IS NOT NULL)
                 -- T3's writeBeforeStart can finish a command before starting a provider turn.
                 AND NOT EXISTS (
                     WITH commands(signal, kind, outcome) AS (VALUES
                         ('background-compaction', 'compaction', 'completed'),
                         ('provider-sign-out', 'command_execution', 'completed'),
                         ('provider-sign-out', 'error', 'failed'),
                         ('empty-compaction', 'error', 'failed'),
                         ('empty-compaction', 'compaction', 'failed'),
                         ('removed-worktree-compaction', 'error', 'failed')
                     )
                     SELECT 1 FROM orchestration_v2_projection_turn_items i
                     JOIN commands c ON i.type = c.kind AND i.status = c.outcome
                       AND i.turn_item_id GLOB 'turn-item:run:*:signal:' || c.signal
                     WHERE json_extract(a.payload_json, '$.status') = c.outcome
                       AND json_extract(a.payload_json, '$.providerTurnId') IS NULL
                       AND json_extract(i.payload_json, '$.providerTurnId') IS NULL
                       AND json_extract(a.payload_json, '$.startedAt') = json_extract(a.payload_json, '$.completedAt')
                       AND i.thread_id = a.thread_id
                       AND (i.provider_thread_id = json_extract(a.payload_json, '$.providerThreadId')
                            OR c.signal = 'provider-sign-out'
                            OR (c.signal = 'empty-compaction' AND i.type = 'error'))
                       AND json_extract(i.payload_json, '$.runId') = json_extract(a.payload_json, '$.runId')
                       AND json_extract(i.payload_json, '$.nodeId') = json_extract(a.payload_json, '$.rootNodeId')
                 )
             )",
            extract::T3_ATTEMPTS,
        ))?;
        let mut rows = rows.query([])?;
        while let Some(r) = rows.next()? {
            let (log, thread): (Option<String>, Option<String>) = (r.get(1)?, r.get(2)?);
            let Some(thread) = thread else {
                continue;
            };
            let Some(owner) = threads.get_mut(&thread) else {
                continue;
            };
            let stores: &[App] = match r.get::<_, Option<String>>(0)?.as_deref() {
                Some("claudeAgent") => &[App::Claude],
                Some("codex") => &[App::Codex],
                Some("opencode") => &[App::OpenCode],
                Some(_) => continue,
                None => {
                    owner.held.get_or_insert(Keep::UnclearLog);
                    &[App::Claude, App::Codex, App::OpenCode]
                }
            };
            for &store in stores {
                let by = match &log {
                    Some(id) => ran_by.entry(SourceId::new(store, id)).or_default(),
                    None => {
                        owner.held.get_or_insert(Keep::MissingSession);
                        missing_sessions.entry(store).or_default()
                    }
                };
                if !by.contains(&thread) {
                    by.push(thread.clone());
                }
            }
        }
        Ok((Some(threads), ran_by, stamps, missing_sessions))
    })
}

fn finish_inherited_from_deleted_parent(
    db: &Reader,
    t3: Option<&Database>,
    chat: &Chat,
) -> Result<Option<Finished>> {
    let Some(t3) = t3 else { return Ok(None) };
    let archived = |id| -> Result<Option<Source>> {
        let mut sources = db
            .sources_of(id)?
            .into_iter()
            .filter(|s| s.id.store == App::T3);
        Ok(sources.next().filter(|_| sources.next().is_none()))
    };
    let mut seen = HashSet::new();
    let mut current = chat.clone();
    while seen.insert(current.id) {
        let Some(parent) = current.details.started_by else {
            return Ok(None);
        };
        let (Some(side), Some(root)) = (archived(current.id)?, archived(parent)?) else {
            return Ok(None);
        };
        let Some(at) = side.checked_at else {
            return Ok(None);
        };
        if root.checked_at != Some(at)
            || [&side, &root]
                .iter()
                .any(|s| s.gone_at.is_none_or(|gone| gone < at))
        {
            return Ok(None);
        }
        let Some(parent) = db.chat(parent)? else {
            return Ok(None);
        };
        let Some(finish) = parent.details.finished else {
            return Ok(None);
        };
        if finish.at > at || current.details.finished != Some(finish) {
            return Ok(None);
        }
        let Some(nested) = t3.read(|conn| {
            let mut query = conn.prepare_cached(
                "SELECT s.payload_json, p.payload_json, p.archived_at,
                    coalesce(s.deleted_at != '' AND s.deleted_at = p.deleted_at, 0),
                    s.thread_id IS NULL AND p.thread_id IS NULL
             FROM (SELECT 1)
             LEFT JOIN orchestration_v2_projection_threads s ON s.thread_id=?1
             LEFT JOIN orchestration_v2_projection_threads p ON p.thread_id=?2",
            )?;
            let mut rows = query.query([&side.id.id, &root.id.id])?;
            let r = rows.next()?.context("missing T3 deletion evidence")?;
            let deleted_together: bool = r.get(3)?;
            let both_rows_gone: bool = r.get(4)?;
            if !deleted_together {
                return Ok(both_rows_gone.then_some(false));
            }
            let child: Value = serde_json::from_str(&r.get::<_, String>(0)?)?;
            let parent: Value = serde_json::from_str(&r.get::<_, String>(1)?)?;
            if side_parent(&child) != Some(root.id.id.as_str()) {
                return Ok(None);
            }
            if side_parent(&parent).is_some() {
                return Ok(Some(true));
            }
            let found = extract::t3_finished(conn, &root.id.id, r.get(2)?, &parent)?;
            Ok((found == Some(finish)).then_some(false))
        })?
        else {
            return Ok(None);
        };
        if !nested {
            return Ok(Some(finish));
        }
        current = parent;
    }
    Ok(None)
}

fn side_parent(payload: &Value) -> Option<&str> {
    let lineage = &payload["lineage"];
    (lineage["sideChat"] == true).then(|| lineage["parentThreadId"].as_str().unwrap_or_default())
}

fn pull_requests(thread: &Value) -> impl Iterator<Item = (&str, Option<&Value>)> {
    let list = thread["pullRequests"].as_array().into_iter().flatten();
    let list = list.map(|p| (p, Some(&p["snapshot"]["state"])));
    let single = ["linkedPullRequest", "branchPullRequest"].map(|key| (&thread[key], None));
    let all = list.chain(single.into_iter().filter(|(p, _)| !p.is_null()));
    all.map(|(p, state)| (p["url"].as_str().unwrap_or_default(), state))
}

fn open_pull_requests<'a>(threads: impl Iterator<Item = &'a Value>) -> HashMap<String, bool> {
    let mut open = HashMap::new();
    for (url, state) in threads.flat_map(pull_requests) {
        if let Some(state) = state {
            *open.entry(url.to_owned()).or_default() |=
                !matches!(state.as_str(), Some("merged" | "closed"));
        }
    }
    open
}

pub struct Revision<'a> {
    pub thread: &'a str,
    pub rollout: &'a str,
}

pub fn revision_ids(path: &Path) -> Option<Revision<'_>> {
    let (thread, rollout) = extract::codex_revision(path)?;
    Some(Revision { thread, rollout })
}

pub fn codex_parents(home: &Path) -> Result<HashMap<String, String>> {
    let mut parents = HashMap::new();
    if let Some(path) = codex_state(home)? {
        if let Some(db) = Database::at(path)? {
            db.read(|db| read_parents(db, &mut parents))?;
        }
    }
    Ok(parents)
}

fn read_parents(db: &rusqlite::Connection, parents: &mut HashMap<String, String>) -> Result<()> {
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='thread_spawn_edges')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        let mut edges =
            db.prepare("SELECT child_thread_id, parent_thread_id FROM thread_spawn_edges")?;
        for edge in edges.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
            let (child, parent) = edge?;
            parents.insert(child, parent);
        }
    }
    Ok(())
}

fn codex(
    home: &Path,
    revisions: &mut HashSet<SourceId>,
    parents: &mut HashMap<String, String>,
) -> Result<HashMap<String, CodexChat>> {
    let Some(db) = codex_state(home)? else {
        return Ok(HashMap::new());
    };
    let Some(db) = Database::at(db)? else {
        return Ok(HashMap::new());
    };
    db.read(|db| {
        read_parents(db, parents)?;
        let says: bool = db.query_row(
            "SELECT count(*) FROM pragma_table_info('threads') WHERE name = 'source'",
            [],
            |r| r.get(0),
        )?;
        let ran_by_codex_exec = if says { "source = 'exec'" } else { "0" };
        let mut rows = db.prepare(&format!(
            "SELECT id, archived, is_pinned, {ran_by_codex_exec}, rollout_path FROM threads"
        ))?;
        let chats = rows.query_map([], |r| {
            let id: String = r.get(0)?;
            if let Some(path) = r.get::<_, Option<String>>(4)? {
                if let Some(ids) = revision_ids(Path::new(&path)) {
                    for key in [id.as_str(), ids.thread, ids.rollout] {
                        revisions.insert(SourceId::new(App::Codex, key));
                    }
                }
            }
            let chat = CodexChat {
                archived: r.get(1)?,
                pinned: r.get(2)?,
                ran_by_codex_exec: r.get(3)?,
            };
            Ok((id, chat))
        })?;
        Ok(chats.collect::<rusqlite::Result<_>>()?)
    })
}

pub fn codex_state(home: &Path) -> Result<Option<PathBuf>> {
    let folder = home.join(".codex");
    let version = |name: &str| -> Option<u32> {
        let version = name.strip_prefix("state_")?.strip_suffix(".sqlite")?;
        version.parse().ok()
    };
    let names = names(&folder)?;
    let newest = names.iter().filter_map(|n| Some((version(n)?, n))).max();
    Ok(newest.map(|(_, name)| folder.join(name)))
}

pub const APP_LIST: &str = ".codex/sqlite/codex.db";

/// Claude leaves a file here for each open session, named after the process.
fn running(home: &Path, notes: &mut Vec<String>) -> Result<HashSet<String>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Session {
        pid: u32,
        session_id: String,
    }
    let folder = home.join(".claude/sessions");
    let mut running = HashSet::new();
    for name in names(&folder)?.iter().filter(|n| n.ends_with(".json")) {
        let path = folder.join(name);
        let text = match fs::read(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            text => text?,
        };
        let is_alive = |pid: u32| Path::new(&format!("/proc/{pid}")).exists();
        let pid = name.strip_suffix(".json").and_then(|n| n.parse().ok());
        match serde_json::from_slice::<Session>(&text) {
            Ok(session) if is_alive(session.pid) => drop(running.insert(session.session_id)),
            Ok(_) => {}
            Err(_) if pid.is_some_and(|pid| !is_alive(pid)) => notes.push(format!(
                "{} can't be read, and was left out because that Claude isn't running any more",
                path.display()
            )),
            Err(e) => {
                let what = format!("cannot tell from {} what Claude has open", path.display());
                return Err(e).context(what);
            }
        }
    }
    Ok(running)
}

fn names(folder: &Path) -> Result<Vec<String>> {
    let files = match fs::read_dir(folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        files => files.with_context(|| format!("cannot read {}", folder.display()))?,
    };
    let names = files.map(|f| Ok(f?.file_name().to_string_lossy().into_owned()));
    names.collect()
}
