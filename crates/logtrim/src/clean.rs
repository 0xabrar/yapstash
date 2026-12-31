use crate::{
    claude_fork,
    config::{Config, DeleteMode},
    delete::{self, Deleter, There},
    finished::{codex_state, session, Apps, Family, Keep},
    save::{self, Part, Saved, UnreadableKinds},
    selection::Selection,
};
use anyhow::{bail, ensure, Context, Result};
use extract::{Found, Originals};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::SystemTime,
};
use store::{App, Chat, Filter, Original, Reader, Save, Source, SourceId, Text, Writer};

const MILLIS_PER_SECOND: i64 = 1_000;

#[derive(Debug, Default)]
pub struct Cleaned {
    pub deleted: Vec<Deleted>,
    pub partial_threads: usize,
    pub partial_sessions: usize,
    pub kept: BTreeMap<Keep, usize>,
    pub kept_size: BTreeMap<Keep, u64>,
    pub stays: Vec<(Keep, Deleted)>,
    pub left: usize,
    pub before: usize,
    pub reviews: usize,
    pub archived: BTreeMap<App, usize>,
    pub failed: Vec<String>,
    pub notes: Vec<String>,
    pub unknown: UnreadableKinds,
}

#[derive(Debug)]
pub struct Deleted {
    pub chat: Chat,
    pub chats: usize,
    pub sessions: usize,
    pub threads: usize,
    pub t3_chats: usize,
    pub finished: i64,
    pub in_files: u64,
    pub in_databases: u64,
}

#[cfg(test)]
fn combined_config() -> Config {
    Config {
        delete: DeleteMode::ProvidersAndT3,
        ..Config::default()
    }
}

#[cfg(test)]
pub fn report(home: &Path, db: &Reader, now: i64, at_most: Option<usize>) -> Result<Cleaned> {
    report_only(home, db, now, at_most, &[], &combined_config())
}

pub fn report_only(
    home: &Path,
    db: &Reader,
    now: i64,
    at_most: Option<usize>,
    only: &[SourceId],
    config: &Config,
) -> Result<Cleaned> {
    let stores = extract::open(home)?;
    let selection = Selection::discover(home, db, &stores, &config.sources)?;
    let mut clean = Clean::new(
        home,
        &stores,
        delete::open_for_report(home),
        db,
        now,
        config,
        selection,
    )?;
    let mut done = Cleaned {
        notes: clean.apps.notes.clone(),
        ..Cleaned::default()
    };
    done.failed.extend(clean.selection.failed.iter().cloned());
    done.notes.extend(clean.selection.notes.iter().cloned());
    let mut families = families(db, &mut done)?;
    clean.select(db, &mut families, only)?;
    if at_most.is_some() {
        clean.largest_first(&mut families);
    }
    for group in clean.groups(&families) {
        match clean.plan(db, &group, &mut done, at_most) {
            Ok(plan) => {
                for id in &plan.archive {
                    *done.archived.entry(id.store).or_default() += 1;
                }
                done.deleted.extend(plan.deleted);
            }
            Err(keep) => {
                for &family in &group.families {
                    let last = family.chats.iter().filter_map(|c| c.last_at).max();
                    let stays = clean.deleted(family, last.unwrap_or_default())?;
                    *done.kept_size.entry(keep).or_default() += stays.in_files + stays.in_databases;
                    *done.kept.entry(keep).or_default() += config.delete.count(family);
                    done.stays.push((keep, stays));
                }
            }
        }
    }
    if only.is_empty() {
        clean.reviews(home, &mut done, |_, _| Ok(()));
    }
    done.unknown = clean.unknown;
    done.failed.extend(clean.apps.history_errors);
    Ok(done)
}

#[cfg(test)]
pub fn run(
    home: &Path,
    db: &mut Writer,
    now: i64,
    at_most: Option<usize>,
) -> Result<(Saved, Cleaned)> {
    run_only(home, db, now, at_most, &[], &combined_config())
}

pub fn run_only(
    home: &Path,
    db: &mut Writer,
    now: i64,
    at_most: Option<usize>,
    only: &[SourceId],
    config: &Config,
) -> Result<(Saved, Cleaned)> {
    run_with(home, db, now, at_most, only, delete::open(home), config)
}

fn chosen(families: &mut Vec<Family>, only: &[SourceId], mode: DeleteMode) {
    families.retain(|family| family.sources.iter().any(|s| mode.includes(s.id.store)));
    if !only.is_empty() {
        families.retain(|family| family.sources.iter().any(|s| only.contains(&s.id)));
    }
}

fn run_with(
    home: &Path,
    db: &mut Writer,
    now: i64,
    at_most: Option<usize>,
    only: &[SourceId],
    deleters: Vec<Box<dyn Deleter>>,
    config: &Config,
) -> Result<(Saved, Cleaned)> {
    let recovery = delete::recover_journals(home, &config.sources);
    let stores = extract::open(home)?;
    let selection = Selection::discover(home, db, &stores, &config.sources)?;
    let mut saved = save::run_with_priority(db, &stores, now, false, &selection)?;
    if let Err(error) = recovery {
        saved.failed.push(format!(
            "cannot recover an interrupted database update: {error:#}"
        ));
    }
    let mut clean = Clean::new(home, &stores, deleters, db, now, config, selection)?;
    let mut done = Cleaned {
        notes: clean.apps.notes.clone(),
        ..Cleaned::default()
    };
    let mut families = families(db, &mut done)?;
    clean.select(db, &mut families, only)?;
    clean.save_side_finishes(db, &mut families)?;
    if only.is_empty() {
        clean.reviews(home, &mut done, |codex, id| codex.delete(id));
    }
    if at_most.is_some() {
        clean.largest_first(&mut families);
    }
    for group in clean.groups(&families) {
        let plan = clean.plan(db, &group, &mut done, at_most);
        if let Err(Keep::Differs) = plan {
            for chat in group.families.iter().flat_map(|f| &f.chats) {
                if let Err(e) = save::read_again(db, chat) {
                    done.failed.push(format!("chat {}: {e:#}", chat.id));
                }
            }
        }
        let mut plan = match plan {
            Ok(plan) => plan,
            Err(keep) => {
                *done.kept.entry(keep).or_default() += group
                    .families
                    .iter()
                    .map(|f| config.delete.count(f))
                    .sum::<usize>();
                continue;
            }
        };
        let result = clean
            .can_delete_all(&plan, &mut done.failed)
            .and_then(|()| clean.archive(db, &group, &mut plan, &mut done))
            .and_then(|()| clean.clean(db, &group, &plan, &mut done.failed));
        for (family, deleted) in group.families.iter().zip(plan.deleted) {
            if let Err(keep) = result {
                let remaining = family
                    .sources
                    .iter()
                    .filter(|s| {
                        config.delete.includes(s.id.store) && clean.there.contains_key(&s.id)
                    })
                    .count();
                if remaining > 0 {
                    if config.delete == DeleteMode::Providers {
                        let removed = deleted.sessions - remaining;
                        if removed > 0 {
                            done.partial_sessions += removed;
                            done.notes.push(format!(
                                "Cleanup stopped for chat {} after removing {removed} of its {} provider sessions",
                                deleted.chat.id, deleted.sessions
                            ));
                        }
                        *done.kept.entry(keep).or_default() += remaining;
                        continue;
                    }
                    let removed = family
                        .sources
                        .iter()
                        .filter(|s| s.id.store == App::T3 && !clean.there.contains_key(&s.id))
                        .count();
                    if removed > 0 {
                        done.partial_threads += removed;
                        done.notes.push(format!(
                            "Cleanup stopped for chat {} after T3 Code removed {removed} of its threads",
                            deleted.chat.id
                        ));
                    }
                    *done.kept.entry(keep).or_default() += config.delete.count(family);
                    continue;
                }
            }
            done.deleted.push(deleted);
        }
    }
    for deleter in &clean.deleters {
        if let Err(e) = deleter.finish() {
            done.notes.push(format!("{e:#}"));
        }
    }
    done.unknown = clean.unknown;
    done.failed.extend(clean.apps.history_errors);
    Ok((saved, done))
}

impl DeleteMode {
    fn count(self, family: &Family) -> usize {
        match self {
            Self::Providers => family
                .sources
                .iter()
                .filter(|s| s.id.store != App::T3)
                .count(),
            Self::ProvidersAndT3 => family.chats.len(),
        }
    }
}

type Links = HashSet<(SourceId, SourceId)>;

struct Group<'a> {
    families: Vec<&'a Family>,
    links: Links,
}

impl Group<'_> {
    fn codex_children_before_parents(&self) -> HashSet<(&SourceId, &SourceId)> {
        let mut links: HashSet<_> = self
            .links
            .iter()
            .map(|(child, base)| (child, base))
            .collect();
        for family in &self.families {
            // A subagent can name its parent in the log even when Codex has no spawn edge.
            let logs = |id| family.sources_of(id).filter(|s| s.id.store == App::Codex);
            for chat in family.chats.iter().filter(|c| c.details.app == App::Codex) {
                if let Some(parent) = chat.details.started_by {
                    for child in logs(chat.id) {
                        links.extend(logs(parent).map(|base| (&child.id, &base.id)));
                    }
                }
            }
        }
        links
    }

    fn deletion_order(
        &self,
        mut archived: impl FnMut(&SourceId, &SourceId) -> Result<bool, Keep>,
    ) -> Result<Vec<SourceId>, Keep> {
        let links = self.codex_children_before_parents();
        let sources = self
            .families
            .iter()
            .flat_map(|f| f.sources.iter().map(|s| &s.id));
        if links.is_empty() {
            return Ok(sources.cloned().collect());
        }

        let ids: Vec<_> = sources.collect();
        let positions: HashMap<_, _> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        let mut bases = vec![Vec::new(); ids.len()];
        let mut remaining = vec![0usize; ids.len()];
        for (child, base) in links {
            let &index = positions.get(child).ok_or(Keep::CodexHistory)?;
            if let Some(&parent) = positions.get(base) {
                bases[index].push(parent);
                remaining[parent] += 1;
            } else if !archived(child, base)? {
                return Err(Keep::CodexHistory);
            }
        }

        let mut ready = VecDeque::new();
        for t3 in [true, false] {
            for (i, id) in ids.iter().enumerate() {
                if remaining[i] == 0 && (id.store == App::T3) == t3 {
                    ready.push_back(i);
                }
            }
        }
        let mut order = Vec::with_capacity(ids.len());
        while let Some(child) = ready.pop_front() {
            order.push(ids[child].clone());
            for &base in &bases[child] {
                remaining[base] -= 1;
                if remaining[base] == 0 {
                    ready.push_back(base);
                }
            }
        }
        if order.len() != ids.len() {
            return Err(Keep::CodexHistory);
        }
        Ok(order)
    }
}

enum Checked {
    Thread(String, store::Tokens, store::Git, Vec<SourceId>),
    Logs(Vec<LogFile>),
    History(Box<extract::Reading>),
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct LogFile {
    device: u64,
    inode: u64,
    modified: SystemTime,
    claude_changed: Option<(i64, i64)>,
    size: u64,
    path: PathBuf,
}

struct ClaudeFork {
    parent: SourceId,
    copy: LogFile,
    original: LogFile,
}

enum Deletion {
    Done,
    HasNews,
}

struct Plan {
    archive: Vec<SourceId>,
    deleted: Vec<Deleted>,
    read: HashMap<SourceId, Checked>,
    order: Vec<SourceId>,
    links: Links,
}

fn families(db: &Reader, done: &mut Cleaned) -> Result<Vec<Family>> {
    let chats = db.chats()?.into_iter();
    let (live, deleted): (Vec<_>, Vec<_>) = chats.partition(|c| c.deleted_at.is_none());
    done.before = deleted.len();
    let ids: HashSet<i64> = live.iter().map(|c| c.id).collect();
    let starter = |c: &Chat| c.details.started_by.filter(|by| ids.contains(by));
    let mut children: HashMap<i64, Vec<i64>> = HashMap::new();
    for chat in &live {
        if let Some(by) = starter(chat) {
            children.entry(by).or_default().push(chat.id);
        }
    }
    let mut sources: HashMap<i64, Vec<Source>> = HashMap::new();
    for source in db.sources()? {
        if source.gone_at.is_none() {
            sources.entry(source.chat).or_default().push(source);
        }
    }
    let mut roots_then_cycles: Vec<_> = live.iter().map(|c| (starter(c).is_some(), c.id)).collect();
    roots_then_cycles.sort();
    let mut left: HashMap<i64, Chat> = live.into_iter().map(|c| (c.id, c)).collect();
    let mut families = vec![];
    for (_, first) in roots_then_cycles {
        let mut chats: Vec<Chat> = left.remove(&first).into_iter().collect();
        let mut n = 0;
        while let Some(chat) = chats.get(n) {
            let started = children.get(&chat.id).into_iter().flatten();
            let started: Vec<_> = started.filter_map(|id| left.remove(id)).collect();
            chats.extend(started);
            n += 1;
        }
        if chats.is_empty() {
            continue;
        }
        let of_chats = chats.iter().filter_map(|c| sources.remove(&c.id));
        let mut sources: Vec<Source> = of_chats.flatten().collect();
        sources.sort_by_key(|s| s.id.store != App::T3);
        families.push(Family { chats, sources });
    }
    Ok(families)
}

struct Clean<'a> {
    config: &'a Config,
    selection: Selection,
    stores: &'a [Box<dyn Originals>],
    deleters: Vec<Box<dyn Deleter>>,
    apps: Apps,
    there: There,
    forks: HashMap<SourceId, ClaudeFork>,
    fork_holds: HashMap<i64, Keep>,
    planned_families: usize,
    now: i64,
    read_up_to_at_start: HashMap<SourceId, String>,
    unsaved: HashMap<SourceId, Unsaved>,
    unknown: UnreadableKinds,
}

#[derive(Clone, Copy, PartialEq)]
enum Unsaved {
    Unknown,
    Nothing,
    From(i64),
}

impl<'a> Clean<'a> {
    fn new(
        home: &'a Path,
        stores: &'a [Box<dyn Originals>],
        deleters: Vec<Box<dyn Deleter>>,
        db: &Reader,
        now: i64,
        config: &'a Config,
        selection: Selection,
    ) -> Result<Self> {
        let mut apps = Apps::read(home)?;
        let there = list_readable(stores);
        if there.keys().any(|id| id.store == App::Codex) {
            apps.scan_rollouts()?;
        }
        let sources = db.sources()?;
        let any = |app| {
            (sources.iter())
                .any(|s| s.id.store == app && s.gone_at.is_none() && selection.includes(&s.id))
        };
        ensure!(
            apps.has_t3() || !any(App::T3),
            "T3 Code's database can't be found, and only it knows which chats are finished"
        );
        ensure!(
            codex_state(home)?.is_some() || !any(App::Codex),
            "Codex's database can't be found, and only it knows which chats are pinned there"
        );
        let read_up_to_at_start = sources.into_iter().map(|s| (s.id, s.read_up_to)).collect();
        Ok(Self {
            config,
            selection,
            read_up_to_at_start,
            unsaved: HashMap::new(),
            unknown: UnreadableKinds::default(),
            there,
            forks: HashMap::new(),
            fork_holds: HashMap::new(),
            planned_families: 0,
            stores,
            deleters,
            apps,
            now,
        })
    }

    fn store(&self, app: App) -> Result<&'a dyn Originals> {
        let mut stores = self.stores.iter().map(|s| &**s);
        stores
            .find(|s| s.store() == app)
            .with_context(|| format!("the chats of {app} can't be found"))
    }

    fn deleter(&self, app: App) -> Result<&dyn Deleter> {
        let mut deleters = self.deleters.iter().map(|d| &**d);
        deleters
            .find(|d| d.store() == app)
            .with_context(|| format!("the chats of {app} can't be deleted"))
    }

    fn select(&mut self, db: &Reader, families: &mut Vec<Family>, only: &[SourceId]) -> Result<()> {
        if !only.is_empty() {
            families.retain(|f| {
                f.sources.iter().any(|s| only.contains(&s.id))
                    || (f.chats.len() == 1 && f.chats[0].details.app == App::Claude)
            });
        }
        self.apps.side_finishes(db, families)?;
        let mut parents = HashMap::new();
        for (index, family) in families.iter().enumerate() {
            for source in &family.sources {
                if source.id.store == App::Claude
                    && !source.id.id.contains('@')
                    && family
                        .sources_of(source.chat)
                        .any(|s| s.id.store == App::T3 && self.apps.owns(&s.id, &source.id))
                {
                    parents.insert(source.id.clone(), index);
                }
            }
        }

        let mut attached = Vec::new();
        for family in families.iter() {
            let root = &family.chats[0];
            if root.details.app != App::Claude
                || root.details.started_by.is_some()
                || root.details.kind != store::ChatKind::Main
                || self.excluded(family)
            {
                continue;
            }
            let Some(source) = family
                .sources_of(root.id)
                .find(|s| s.id.store == App::Claude && !s.id.id.contains('@'))
            else {
                continue;
            };
            let id = &source.id;
            let Some(found) = self.there.get(id) else {
                continue;
            };
            if !self.apps.unclaimed(id)
                || !Path::new(&found.location)
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file())
            {
                continue;
            }
            let Some(parent) = claude_fork::parent(Path::new(&found.location), &id.id) else {
                continue;
            };
            self.fork_holds.insert(root.id, Keep::ClaudeFork);
            if self.apps.open_in_app(id) {
                self.fork_holds.insert(root.id, Keep::OpenInApp);
                continue;
            }
            let parent = SourceId::new(App::Claude, parent);
            let Some(&target) = parents.get(&parent) else {
                continue;
            };
            let owner = &families[target];
            if family.chats.len() != 1
                || family.sources.len() != 1
                || self.apps.archived(id).is_some()
                || db.sources_of(root.id)?.len() != 1
            {
                continue;
            }
            if let Err(hold) = self.activity(owner) {
                self.fork_holds.insert(root.id, hold);
                continue;
            }
            let Some(fork) = self.prove_fork(id, parent) else {
                continue;
            };
            self.forks.insert(id.clone(), fork);
            attached.push((target, root.clone(), source.clone()));
        }
        for (target, root, source) in attached {
            families[target].chats.push(root);
            families[target].sources.push(source);
        }
        families.retain(|f| {
            !f.sources
                .iter()
                .any(|s| s.chat == f.chats[0].id && self.forks.contains_key(&s.id))
        });
        chosen(families, only, self.config.delete);
        Ok(())
    }

    fn prove_fork(&self, id: &SourceId, parent: SourceId) -> Option<ClaudeFork> {
        let plain = |id: &SourceId| {
            let [file]: [LogFile; 1] = self.log_files(id).ok()?.try_into().ok()?;
            let found = self.there.get(id)?;
            (file.path.extension()? == "jsonl"
                && file.path == Path::new(&found.location)
                && !self.selection.excludes_claude(found))
            .then_some(file)
        };
        let copy = plain(id)?;
        let original = plain(&parent)?;
        let fork = ClaudeFork {
            parent,
            copy,
            original,
        };
        if !delete::no_claude_side_folder(&fork.copy.path, &id.id).ok()?
            || !claude_fork::verified(
                &fork.copy.path,
                &id.id,
                &fork.original.path,
                &fork.parent.id,
            )
        {
            return None;
        }
        self.fork_unchanged(id, &fork).ok()?.then_some(fork)
    }

    fn fork_unchanged(&self, id: &SourceId, fork: &ClaudeFork) -> Result<bool> {
        let (logs, duplicates) = self.store(App::Claude)?.list_with_copies()?;
        if duplicates
            .iter()
            .any(|f| f.id == *id || f.id == fork.parent)
            || logs
                .iter()
                .any(|f| f.id != *id && session(&f.id.id) == id.id)
            || !self.apps.unclaimed(id)
            || self.apps.archived(id).is_some()
            || !delete::no_claude_side_folder(&fork.copy.path, &id.id)?
        {
            return Ok(false);
        }
        Ok(
            self.log_files(&fork.parent)? == std::slice::from_ref(&fork.original)
                && self.log_files(id)? == std::slice::from_ref(&fork.copy),
        )
    }

    fn excluded(&self, family: &Family) -> bool {
        family
            .sources
            .iter()
            .any(|s| !self.selection.includes(&s.id))
            || self
                .apps
                .logs_behind(family)
                .any(|id| !self.selection.enabled(id.store))
    }

    fn activity(&self, family: &Family) -> Result<i64, Keep> {
        if self.excluded(family) {
            return Err(Keep::Excluded);
        }
        let at = match self.apps.finished(family) {
            Err(Keep::OutsideT3) => {
                return Err(self
                    .fork_holds
                    .get(&family.chats[0].id)
                    .copied()
                    .unwrap_or(Keep::OutsideT3));
            }
            result => result?,
        };
        let wait = i64::from(self.config.cleanup.retention_seconds.get()) * MILLIS_PER_SECOND;
        let cutoff = u64::try_from(self.now.saturating_sub(wait))
            .ok()
            .and_then(|ms| {
                SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(ms))
            });
        let recent_copy = family
            .sources
            .iter()
            .filter_map(|s| self.forks.get(&s.id))
            .any(|fork| Some(fork.copy.modified) > cutoff);
        if at.saturating_add(wait) > self.now || recent_copy {
            return Err(Keep::Waiting);
        }
        if family.sources.iter().any(|s| self.apps.open_in_app(&s.id)) {
            return Err(Keep::OpenInApp);
        }
        Ok(at)
    }

    fn eligible(
        &self,
        family: &Family,
        group: &Group<'_>,
        mut unreadable: impl FnMut(anyhow::Error) -> Keep,
    ) -> Result<i64, Keep> {
        let at = self.activity(family)?;
        let all = group.families.iter().flat_map(|f| &f.sources);
        let together: HashSet<&SourceId> = all.map(|s| &s.id).collect();
        let own: HashSet<&SourceId> = family.sources.iter().map(|s| &s.id).collect();
        for id in &own {
            if !self.there.contains_key(id) {
                return Err(Keep::Missing);
            }
            let deleter = self.deleter(id.store);
            let takes = deleter.and_then(|d| d.deleted_together_with(&id.id, &self.there));
            let takes = takes
                .with_context(|| format!("cannot check what deleting {id} would remove"))
                .map_err(&mut unreadable)?;
            if !takes.iter().all(|id| together.contains(id)) {
                return Err(Keep::TakesOthers);
            }
        }
        let exists_outside_family = |id: &SourceId| {
            (self.there.contains_key(id) || self.apps.shared_history(id)) && !own.contains(id)
        };
        if self.apps.logs_behind(family).any(exists_outside_family) {
            return Err(Keep::UnclearLog);
        }
        Ok(at)
    }

    fn largest_first(&self, families: &mut [Family]) {
        families.sort_by_cached_key(|family| {
            let due = self.activity(family).is_ok();
            let size = due.then(|| match self.size(family) {
                Ok((files, databases)) => files + databases,
                Err(_cannot_be_deleted_either) => 0,
            });
            Reverse(size)
        });
    }

    fn check(
        &mut self,
        db: &Reader,
        family: &Family,
        failed: &mut Vec<String>,
    ) -> Result<HashMap<SourceId, Checked>, Keep> {
        let mut read = HashMap::new();
        let mut unknown = false;
        let mut live_owners = HashSet::new();
        for chat in &family.chats {
            let sources: Vec<_> = family.sources_of(chat.id).collect();
            let live = if chat.details.app == App::T3 {
                sources.iter().any(|s| s.id.store == App::T3)
            } else {
                chat.details
                    .started_by
                    .is_some_and(|id| live_owners.contains(&id))
            };
            if live {
                live_owners.insert(chat.id);
            } else if chat.details.app != App::T3
                && sources
                    .iter()
                    .any(|s| s.checked_at.is_none() && !self.forks.contains_key(&s.id))
            {
                return Err(Keep::UnclearLog);
            }
            let (keep, why) = match self.check_chat(db, chat, &sources, &mut read) {
                Ok(None) => continue,
                Ok(Some((Keep::Waiting, _))) => return Err(Keep::Waiting),
                Ok(Some((Keep::Unknown, _))) => {
                    unknown = true;
                    continue;
                }
                Ok(Some(wrong)) => wrong,
                Err(e) => (Keep::Unreadable, format!("{e:#}")),
            };
            failed.push(format!("chat {}: {why}", chat.id));
            return Err(keep);
        }
        if unknown {
            return Err(Keep::Unknown);
        }
        Ok(read)
    }

    fn check_chat(
        &mut self,
        db: &Reader,
        chat: &Chat,
        sources: &[&Source],
        read: &mut HashMap<SourceId, Checked>,
    ) -> Result<Option<(Keep, String)>> {
        let mut saved = vec![];
        db.scan(chat.id, &Filter::default(), |entry| {
            saved.push(entry);
            Ok(true)
        })?;
        let mut parts = vec![];
        let mut unknown = false;
        for source in sources {
            let id = &source.id;
            let store = self.store(id.store)?;
            let found = self
                .there
                .get(id)
                .with_context(|| format!("{id} is missing"))?;
            if matches!(id.store, App::Claude | App::Codex) {
                let files = self.log_files(id)?;
                ensure!(
                    files
                        .iter()
                        .any(|file| file.path == Path::new(&found.location)),
                    "{id} is missing"
                );
                for file in &files {
                    let log = Found {
                        id: id.clone(),
                        location: file.path.to_string_lossy().into_owned(),
                    };
                    let metadata = self.selection.read(store, &log, None, db)?;
                    if self.selection.excludes_claude(&log)
                        || self
                            .selection
                            .matches_project(metadata.about.project.as_deref())
                    {
                        return Ok(Some((Keep::Excluded, format!("{id} changed project"))));
                    }
                    if let Some(fork) = self.forks.get(id) {
                        if metadata.about.started_by.is_some() || file != &fork.copy {
                            return Ok(Some((
                                Keep::News,
                                format!("{id} changed after verification"),
                            )));
                        }
                    } else if chat.details.app != App::T3 {
                        let parent = match metadata.about.started_by {
                            Some(parent) => db.source(&parent)?.map(|s| s.chat),
                            None => None,
                        };
                        if parent.is_none() || parent != chat.details.started_by {
                            return Ok(Some((Keep::UnclearLog, format!("{id} changed parent"))));
                        }
                    }
                }
                read.insert(id.clone(), Checked::Logs(files));
                continue;
            }
            let reading = store
                .read_for_archive(found, None, db)
                .with_context(|| id.to_string())?;
            if self
                .selection
                .matches_project(reading.about.project.as_deref())
            {
                return Ok(Some((Keep::Excluded, format!("{id} changed project"))));
            }
            if id.store != App::T3 && !reading.at_checkpoint(&source.read_up_to) {
                if !reading.unknown.is_empty() {
                    self.unknown.add(id.store, &reading.unknown);
                    return Ok(Some((Keep::Unknown, String::new())));
                }
                return Ok(Some((
                    Keep::Differs,
                    format!("{id} changed since the last save"),
                )));
            }
            if id.store == App::T3 {
                let is_dated = |at| chat.started_at <= Some(at) && Some(at) <= chat.last_at;
                if !reading.active.times().all(is_dated) {
                    let why = format!("{id} was used at a time that isn't saved");
                    return Ok(Some((Keep::Differs, why)));
                }
            } else if self.recent(&reading) {
                return Ok(Some((Keep::Waiting, String::new())));
            }
            self.unknown.add(id.store, &reading.unknown);
            unknown |= !reading.unknown.is_empty();
            if id.store == App::T3 && reading.about.git != chat.details.git {
                if sources.iter().filter(|s| s.id.store == App::T3).count() > 1 {
                    return Ok(Some((
                        Keep::Differs,
                        format!("{id} shares a session with another thread and its Git details differ from the shared snapshot"),
                    )));
                }
                return Ok(Some((
                    Keep::Differs,
                    format!("{id} has different Git details. Sync again before cleanup"),
                )));
            }
            if reading.about.tokens != source.tokens {
                let why = format!(
                    "{id} has other token totals than were saved. Sync again before cleanup"
                );
                return Ok(Some((Keep::Differs, why)));
            }
            let found = found.clone();
            for entry in &reading.entries {
                if let Some(from) = &entry.copied_from {
                    let thread = db.source(from)?;
                    if from.store != App::T3
                        || !thread.is_some_and(|thread| {
                            thread.chat == chat.id || self.was_all_saved(&thread, entry.time)
                        })
                    {
                        return Ok(Some((
                            Keep::Differs,
                            format!(
                                "the saved copy differs at {}: the handoff could not be verified",
                                entry.reference
                            ),
                        )));
                    }
                }
            }
            if id.store == App::OpenCode {
                read.insert(id.clone(), Checked::History(Box::new(reading)));
            } else {
                read.insert(
                    id.clone(),
                    Checked::Thread(
                        reading.read_up_to.clone(),
                        reading.about.tokens,
                        reading.about.git.clone(),
                        reading.about.same_chat.clone(),
                    ),
                );
                parts.push(Part { found, reading });
            }
        }
        if unknown {
            return Ok(Some((Keep::Unknown, String::new())));
        }
        for log in sources
            .iter()
            .filter(|s| matches!(s.id.store, App::Claude | App::Codex))
        {
            if parts.is_empty()
                || parts
                    .iter()
                    .any(|part| part.reading.about.same_chat.contains(&log.id))
            {
                continue;
            }
            let retry = log.checked_at.is_some()
                && db
                    .sources_of(chat.id)?
                    .iter()
                    .any(|s| s.id.store == App::T3 && checked_before_deletion(s).is_some());
            if !retry {
                return Ok(Some((
                    Keep::UnclearLog,
                    format!("{} has no matching T3 session", log.id),
                )));
            }
        }
        parts.sort_by(|a, b| a.found.id.cmp(&b.found.id));
        let expected = save::merge_t3_threads(db, parts, &BTreeSet::from([chat.id]))?;
        if saved != expected {
            let differs = expected.iter().zip(&saved).find(|(a, b)| a != b);
            let at = differs.map_or("its end", |(entry, _)| &entry.reference);
            return Ok(Some((
                Keep::Differs,
                format!("the saved copy differs at {at}"),
            )));
        }
        Ok(None)
    }

    fn recent(&self, reading: &extract::Reading) -> bool {
        let wait = i64::from(self.config.cleanup.retention_seconds.get()) * MILLIS_PER_SECOND;
        reading
            .active
            .times()
            .chain(reading.entries.iter().map(|e| e.time))
            .any(|at| at.saturating_add(wait) > self.now)
    }

    fn log_files(&self, id: &SourceId) -> Result<Vec<LogFile>> {
        let mut files = vec![];
        for path in self.deleter(id.store)?.files(&id.id)? {
            let meta = path.symlink_metadata()?;
            ensure!(meta.is_file(), "{} is not a regular file", path.display());
            files.push(LogFile {
                device: meta.dev(),
                inode: meta.ino(),
                modified: meta.modified()?,
                claude_changed: (id.store == App::Claude)
                    .then(|| (meta.ctime(), meta.ctime_nsec())),
                size: meta.len(),
                path,
            });
        }
        files.sort();
        Ok(files)
    }

    fn was_all_saved(&mut self, source: &Source, time: i64) -> bool {
        if source.gone_at.is_some() {
            return checked_before_deletion(source).is_some_and(|at| time <= at);
        }
        match self.unsaved(&source.id) {
            Unsaved::Unknown => false,
            Unsaved::Nothing => time < i64::MAX,
            Unsaved::From(first) => time < first,
        }
    }

    fn unsaved(&mut self, id: &SourceId) -> Unsaved {
        if let Some(unsaved) = self.unsaved.get(id) {
            return *unsaved;
        }
        let unsaved = self
            .read_since_start(id)
            .map_or(Unsaved::Unknown, |reading| {
                let saved_copy_no_longer_holds = reading.whole;
                let first = reading.entries.iter().map(|e| e.time).min();
                match first {
                    _ if saved_copy_no_longer_holds => Unsaved::Unknown,
                    None => Unsaved::Nothing,
                    Some(first) => Unsaved::From(first),
                }
            });
        self.unsaved.insert(id.clone(), unsaved);
        unsaved
    }

    fn read_since_start(&self, id: &SourceId) -> Option<extract::Reading> {
        let cursor = self.read_up_to_at_start.get(id)?;
        let store = self.store(id.store).ok()?;
        store.read_for_check(self.there.get(id)?, Some(cursor)).ok()
    }

    fn deleted(&self, family: &Family, finished: i64) -> Result<Deleted> {
        let (in_files, in_databases) = self.size(family)?;
        Ok(Deleted {
            chat: family.chats[0].clone(),
            chats: family.chats.len(),
            sessions: DeleteMode::Providers.count(family),
            threads: family
                .sources
                .iter()
                .filter(|s| s.id.store == App::T3 && self.config.delete.includes(s.id.store))
                .count(),
            t3_chats: family
                .chats
                .iter()
                .filter(|c| c.details.app == App::T3)
                .count(),
            finished,
            in_files,
            in_databases,
        })
    }

    fn size(&self, family: &Family) -> Result<(u64, u64)> {
        let (mut in_files, mut in_databases) = (0, 0);
        for source in &family.sources {
            if !self.config.delete.includes(source.id.store) {
                continue;
            }
            let size = self.deleter(source.id.store)?.size(&source.id.id)?;
            match source.id.store {
                App::T3 | App::OpenCode => in_databases += size,
                App::Claude | App::Codex => in_files += size,
            }
        }
        Ok((in_files, in_databases))
    }

    fn save_side_finishes(&mut self, db: &mut Writer, families: &mut [Family]) -> Result<()> {
        for family in families {
            if self.excluded(family) {
                continue;
            }
            for chat in &family.chats {
                if self.apps.is_side(chat) {
                    db.save_side(chat)?;
                }
            }
        }
        Ok(())
    }

    fn reviews(
        &mut self,
        home: &Path,
        done: &mut Cleaned,
        delete: impl Fn(&dyn Deleter, &str) -> Result<()>,
    ) {
        if !self.selection.enabled(App::Codex) || !self.config.sources.exclude_projects.is_empty() {
            return;
        }
        let all = extract::guardian_reviews(home).unwrap_or_else(|e| {
            done.failed
                .push(format!("reviews by Codex's guardian: {e:#}"));
            vec![]
        });
        for found in &all {
            self.apps.note_rollout(Path::new(&found.location));
        }
        let links = self.apps.history_links();
        for found in all {
            let id = &found.id;
            if self.apps.revised(id) || links.iter().any(|(a, b)| a == id || b == id) {
                done.notes.push(format!(
                    "{id}: guardian review kept because Codex history is incomplete"
                ));
                continue;
            }
            let deleted = || -> Result<bool> {
                let entries = self
                    .store(App::Codex)?
                    .read_for_check(&found, None)?
                    .entries;
                let last = entries.iter().map(|e| e.time).max();
                let seconds = self.config.cleanup.guardian_review_seconds.get();
                let wait = i64::from(seconds) * MILLIS_PER_SECOND;
                let is_over = last.is_some_and(|last| last.saturating_add(wait) <= self.now);
                if !is_over || self.apps.open_in_app(id) {
                    return Ok(false);
                }
                let codex = self.deleter(App::Codex)?;
                let takes = codex.deleted_together_with(&id.id, &self.there)?;
                if let Some(other) = takes.iter().find(|other| *other != id) {
                    bail!("deleting it would delete {other}");
                }
                delete(codex, &id.id)?;
                Ok(true)
            };
            match deleted() {
                Ok(deleted) => done.reviews += deleted as usize,
                Err(e) => done.failed.push(format!("{id}: {e:#}")),
            }
        }
    }

    /// Otherwise the T3 thread would go while its logs stay.
    fn can_delete_all(&self, plan: &Plan, failed: &mut Vec<String>) -> Result<(), Keep> {
        for id in &plan.order {
            let available = self.deleter(id.store).and_then(|d| d.available());
            if let Err(e) = available {
                failed.push(format!("{id}: {e:#}"));
                return Err(Keep::NotDeleted);
            }
        }
        Ok(())
    }

    fn needs_archive(&self, id: &SourceId) -> bool {
        self.config.maintenance.archive_finished_chats && self.apps.archived(id) == Some(false)
    }

    fn archive(
        &mut self,
        db: &mut Writer,
        group: &Group<'_>,
        plan: &mut Plan,
        done: &mut Cleaned,
    ) -> Result<(), Keep> {
        if plan.archive.is_empty() {
            return Ok(());
        }
        let mut fail = |e: anyhow::Error| {
            done.failed
                .push(format!("chat {}: {e:#}", group.families[0].chats[0].id));
            Keep::NotDeleted
        };
        if plan.read.keys().any(|id| id.store == App::Codex) {
            self.apps.scan_rollouts().map_err(&mut fail)?;
        }
        self.recheck(db, group, plan, &mut fail)?;
        for (source, checked) in &plan.read {
            if matches!(checked, Checked::Logs(_))
                && !self.is_unchanged(db, source, checked).map_err(&mut fail)?
            {
                return Err(Keep::News);
            }
        }
        for id in &plan.archive {
            // Codex can archive spawned chats along with their parent.
            if self.apps.archived(id) == Some(false) {
                self.deleter(id.store)
                    .and_then(|d| d.archive(&id.id, self.now))
                    .with_context(|| format!("{id} can't be archived"))
                    .map_err(&mut fail)?;
                self.apps.refresh_archive(id.store).map_err(&mut fail)?;
            }
            if self.apps.archived(id) != Some(true) {
                return Err(fail(anyhow::anyhow!("could not confirm archive of {id}")));
            }
            *done.archived.entry(id.store).or_default() += 1;
        }
        if plan.archive.iter().any(|id| id.store == App::Codex) {
            self.update_locations(db, group).map_err(&mut fail)?;
            for (id, checked) in &mut plan.read {
                if id.store != App::Codex {
                    continue;
                }
                let Checked::Logs(files) = checked else {
                    continue;
                };
                let moved = self.log_files(id).map_err(&mut fail)?;
                if files.len() != moved.len() {
                    return Err(Keep::News);
                }
                for (old, new) in files.iter_mut().zip(moved) {
                    if old.path.file_name() != new.path.file_name() {
                        return Err(Keep::News);
                    }
                    old.path.clone_from(&new.path);
                    if *old != new {
                        return Err(Keep::News);
                    }
                }
            }
        }
        Ok(())
    }

    fn update_locations(&mut self, db: &mut Writer, group: &Group<'_>) -> Result<()> {
        let mut moved: There = self
            .store(App::Codex)?
            .list()?
            .into_iter()
            .map(|found| (found.id.clone(), found))
            .collect();
        for family in &group.families {
            for source in family.sources.iter().filter(|s| s.id.store == App::Codex) {
                let found = moved
                    .remove(&source.id)
                    .with_context(|| format!("{} is missing after archiving", source.id))?;
                if source.location != found.location {
                    let chat = family.chats.iter().find(|c| c.id == source.chat);
                    save_location(
                        db,
                        chat.context("a chat of the family")?,
                        source,
                        &found.location,
                    )?;
                }
                self.there.insert(source.id.clone(), found);
            }
        }
        Ok(())
    }

    fn groups<'f>(&self, families: &'f [Family]) -> Vec<Group<'f>> {
        let mut edges: HashMap<SourceId, Vec<_>> = HashMap::new();
        for (child, base) in self.apps.history_links() {
            for id in [&child, &base] {
                edges
                    .entry(id.clone())
                    .or_default()
                    .push((child.clone(), base.clone()));
            }
        }
        let mut owners = HashMap::new();
        for (i, family) in families.iter().enumerate() {
            for source in &family.sources {
                owners.insert(source.id.clone(), i);
            }
        }
        let mut left: Vec<_> = families.iter().map(Some).collect();
        let mut groups = vec![];
        for i in 0..left.len() {
            let Some(first) = left[i].take() else {
                continue;
            };
            let mut families = vec![first];
            let mut links = Links::new();
            let mut n = 0;
            while n < families.len() {
                let mut more = vec![];
                for source in &families[n].sources {
                    for (child, base) in edges.remove(&source.id).unwrap_or_default() {
                        for id in [&child, &base] {
                            if let Some(&index) = owners.get(id) {
                                more.extend(left[index].take());
                            }
                        }
                        links.insert((child, base));
                    }
                }
                families.extend(more);
                n += 1;
            }
            groups.push(Group { families, links });
        }
        groups
    }

    fn archived_base(&self, db: &Reader, child: &SourceId, base: &SourceId) -> Result<bool> {
        if self.there.contains_key(base) || !self.apps.detached_fork(child, base) {
            return Ok(false);
        }
        let (Some(parent), Some(fork)) = (db.source(base)?, db.source(child)?) else {
            return Ok(false);
        };
        if checked_before_deletion(&parent).is_none()
            || !db.sources_of(fork.chat)?.iter().any(|s| {
                s.id.store == App::T3
                    && match s.gone_at {
                        None => self.apps.owns(&s.id, child),
                        Some(_) => s.checked_at.is_some(),
                    }
            })
        {
            return Ok(false);
        }
        db.scan(parent.chat, &Filter::default(), |_| Ok(true))?;
        Ok(true)
    }

    fn plan(
        &mut self,
        db: &Reader,
        group: &Group<'_>,
        done: &mut Cleaned,
        at_most: Option<usize>,
    ) -> Result<Plan, Keep> {
        let families = &group.families;
        let times = families
            .iter()
            .map(|f| {
                self.eligible(f, group, |e| {
                    done.failed.push(format!("chat {}: {e:#}", f.chats[0].id));
                    Keep::Unreadable
                })
                .map_err(|reason| match reason {
                    Keep::OutsideT3 if families.len() > 1 => Keep::StandaloneHistory,
                    other => other,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut order = group.deletion_order(|child, base| {
            self.archived_base(db, child, base).map_err(|e| {
                done.failed
                    .push(format!("cannot verify saved base {base} of {child}: {e:#}"));
                Keep::Unreadable
            })
        })?;
        order.retain(|id| self.config.delete.includes(id.store));
        if at_most.is_some_and(|limit| self.planned_families + families.len() > limit) {
            done.left += match self.config.delete {
                DeleteMode::Providers => order.len(),
                DeleteMode::ProvidersAndT3 => families.len(),
            };
            return Err(Keep::NextRun);
        }
        let mut deleted = vec![];
        let mut read = HashMap::new();
        for (family, at) in families.iter().zip(times) {
            read.extend(self.check(db, family, &mut done.failed)?);
            deleted.push(self.deleted(family, at).map_err(|e| {
                done.failed
                    .push(format!("chat {}: {e:#}", family.chats[0].id));
                Keep::Unreadable
            })?);
        }
        for id in &order {
            if let Some(fork) = self.forks.get(id) {
                let same = |id: &SourceId, file: &LogFile| matches!(read.get(id), Some(Checked::Logs(files)) if files.as_slice() == std::slice::from_ref(file));
                let direct = read.values().any(|checked| {
                    matches!(checked, Checked::Thread(_, _, _, logs) if logs.contains(&fork.parent))
                });
                if !direct || !same(id, &fork.copy) || !same(&fork.parent, &fork.original) {
                    return Err(Keep::News);
                }
            }
        }
        if !self.forks.is_empty() {
            order.sort_by_key(|id| !self.forks.contains_key(id));
        }
        let archive = order
            .iter()
            .filter(|id| self.needs_archive(id))
            .cloned()
            .collect();
        self.planned_families += families.len();
        Ok(Plan {
            archive,
            deleted,
            read,
            order,
            links: group.links.clone(),
        })
    }

    fn recheck(
        &mut self,
        db: &Reader,
        group: &Group<'_>,
        plan: &Plan,
        mut fail: impl FnMut(anyhow::Error) -> Keep,
    ) -> Result<(), Keep> {
        if plan.order.iter().any(|id| self.forks.contains_key(id)) {
            self.apps.refresh().map_err(&mut fail)?;
            for id in &plan.order {
                if let Some(fork) = self.forks.get(id) {
                    if !self.fork_unchanged(id, fork).map_err(&mut fail)? {
                        return Err(Keep::News);
                    }
                }
            }
        }
        for family in &group.families {
            self.apps.recheck(family).map_err(&mut fail)?;
            self.eligible(family, group, &mut fail)?;
            if !self.apps.recheck_sides(db, family).map_err(&mut fail)? {
                return Err(Keep::News);
            }
        }
        if self.new_dependencies(plan) {
            return Err(Keep::News);
        }
        Ok(())
    }

    fn new_dependencies(&self, plan: &Plan) -> bool {
        plan.read.keys().any(|source| self.apps.revised(source))
            || self.apps.history_links().iter().any(|edge| {
                (plan.read.contains_key(&edge.0) || plan.read.contains_key(&edge.1))
                    && !plan.links.contains(edge)
            })
    }

    fn clean(
        &mut self,
        db: &mut Writer,
        group: &Group<'_>,
        plan: &Plan,
        failed: &mut Vec<String>,
    ) -> Result<(), Keep> {
        let mut fail = |e: anyhow::Error, keep| {
            failed.push(format!("chat {}: {e:#}", group.families[0].chats[0].id));
            keep
        };
        for (source, checked) in &plan.read {
            if plan.archive.is_empty()
                && group.links.is_empty()
                && source.store == App::T3
                && self.config.delete == DeleteMode::ProvidersAndT3
            {
                continue;
            }
            if !self
                .is_unchanged(db, source, checked)
                .map_err(|e| fail(e, Keep::Unreadable))?
            {
                return Err(Keep::News);
            }
        }
        self.recheck(db, group, plan, |e| fail(e, Keep::Unreadable))?;
        if let Some(id) = plan.order.iter().find(|id| self.needs_archive(id)) {
            return Err(fail(
                anyhow::anyhow!("{id} is still unarchived"),
                Keep::NotDeleted,
            ));
        }
        for source in &plan.order {
            db.mark_checked(source, self.now)
                .map_err(|e| fail(e, Keep::NotDeleted))?;
        }
        for (n, id) in plan.order.iter().enumerate() {
            if !self.there.contains_key(id) {
                continue;
            }
            if n > 0 {
                for &family in &group.families {
                    let live = Family {
                        chats: family.chats.clone(),
                        sources: family
                            .sources
                            .iter()
                            .filter(|s| self.there.contains_key(&s.id))
                            .cloned()
                            .collect(),
                    };
                    if !live.sources.is_empty() {
                        self.apps
                            .recheck(&live)
                            .map_err(|e| fail(e, Keep::Unreadable))?;
                        self.activity(&live)?;
                    }
                }
            }
            match self.delete(db, id, plan, n == 0) {
                Ok(Deletion::Done) => {}
                Ok(Deletion::HasNews) => return Err(Keep::News),
                Err(e) => return Err(fail(e, Keep::NotDeleted)),
            }
        }
        Ok(())
    }

    fn discover_new_children(&mut self, app: App) -> Result<()> {
        for found in self.store(app)?.list()? {
            self.there.entry(found.id.clone()).or_insert(found);
        }
        Ok(())
    }

    fn delete(
        &mut self,
        db: &mut Writer,
        id: &SourceId,
        plan: &Plan,
        first: bool,
    ) -> Result<Deletion> {
        let read = &plan.read;
        if matches!(id.store, App::Claude | App::Codex) {
            self.discover_new_children(id.store)?;
        }
        let takes = self
            .deleter(id.store)?
            .deleted_together_with(&id.id, &self.there)?;
        for id in &takes {
            let checked = read
                .get(id)
                .with_context(|| format!("{id} wasn't checked"))?;
            if !self.is_unchanged(db, id, checked)? {
                return Ok(Deletion::HasNews);
            }
        }
        if !plan.links.is_empty()
            || (first && read.keys().any(|s| s.store == App::Codex))
            || id.store == App::Codex
        {
            if plan.links.iter().any(|(_, base)| !read.contains_key(base)) {
                self.apps.refresh()?;
                for (child, base) in &plan.links {
                    if !read.contains_key(base)
                        && self.there.contains_key(child)
                        && (!self.archived_base(db, child, base)?
                            || !self.deleter(base.store)?.files(&base.id)?.is_empty())
                    {
                        return Ok(Deletion::HasNews);
                    }
                }
            } else {
                self.apps.refresh_codex()?;
            }
            self.apps.scan_rollouts()?;
            if self.new_dependencies(plan) {
                return Ok(Deletion::HasNews);
            }
        }
        for (child, base) in &plan.links {
            if base == id
                && (self.there.contains_key(child)
                    || !self.deleter(child.store)?.files(&child.id)?.is_empty())
            {
                return Ok(Deletion::HasNews);
            }
        }
        if self.config.delete == DeleteMode::Providers || self.forks.contains_key(id) {
            for (thread, checked) in read.iter().filter(|(id, _)| id.store == App::T3) {
                if !self.is_unchanged(db, thread, checked)? {
                    return Ok(Deletion::HasNews);
                }
            }
        }
        let result = if let Some(fork) = self.forks.get(id) {
            self.apps.refresh()?;
            if takes.as_slice() != std::slice::from_ref(id)
                || self.apps.open_in_app(id)
                || self.apps.open_in_app(&fork.parent)
                || !self.fork_unchanged(id, fork)?
            {
                return Ok(Deletion::HasNews);
            }
            std::fs::remove_file(&fork.copy.path).map_err(anyhow::Error::from)
        } else {
            if id.store == App::Claude {
                for (copy, fork) in &self.forks {
                    if session(&id.id) == fork.parent.id
                        && (self.there.contains_key(copy)
                            || !self.log_files(copy)?.is_empty()
                            || !delete::no_claude_side_folder(&fork.copy.path, &copy.id)?)
                    {
                        return Ok(Deletion::HasNews);
                    }
                }
            }
            self.deleter(id.store)?.delete(&id.id)
        };
        let listed = self.store(id.store)?.list()?;
        let still_there: HashSet<SourceId> = listed.into_iter().map(|f| f.id).collect();
        // An app can take more with it than it was asked to. Codex deletes the chats that a chat
        // started together with it.
        let family = read
            .keys()
            .filter(|o| o.store == id.store && !takes.contains(o));
        let also = family.filter(|o| self.there.contains_key(o) && !still_there.contains(o));
        let also: Vec<SourceId> = also.cloned().collect();
        let unexpected = !plan.links.is_empty() && id.store == App::Codex && !also.is_empty();
        let (left, gone): (Vec<_>, Vec<_>) =
            takes.into_iter().partition(|id| still_there.contains(id));
        for id in gone.into_iter().chain(also) {
            db.mark_gone(&id, self.now)?;
            self.there.remove(&id);
        }
        result.with_context(|| format!("cannot delete {id}"))?;
        ensure!(left.is_empty(), "{} is still there", left[0]);
        ensure!(!unexpected, "deleting {id} removed other Codex logs");
        Ok(Deletion::Done)
    }

    fn is_unchanged(&self, db: &Reader, id: &SourceId, checked: &Checked) -> Result<bool> {
        let found = self
            .there
            .get(id)
            .with_context(|| format!("{id} is missing"))?;
        let cursor = match checked {
            Checked::Thread(cursor, ..) => Some(cursor.as_str()),
            Checked::Logs(files) => {
                let current = self.log_files(id)?;
                return Ok(current == *files);
            }
            Checked::History(_) => None,
        };
        let news = self.store(id.store)?.read_for_archive(found, cursor, db)?;
        if self
            .selection
            .matches_project(news.about.project.as_deref())
        {
            return Ok(false);
        }
        if let Checked::History(full) = checked {
            return Ok(news.whole && news.same_history(full));
        }
        Ok(matches!(checked, Checked::Thread(_, tokens, git, sessions)
        if news.about.same_chat == *sessions && news.about.tokens == *tokens && news.about.git == *git
            && news.unknown.is_empty() && !news.whole && news.entries.is_empty() && news.active.is_empty()))
    }
}

fn checked_before_deletion(source: &Source) -> Option<i64> {
    source.gone_at.and(source.checked_at)
}

fn list_readable(stores: &[Box<dyn Originals>]) -> There {
    let all = stores.iter().flat_map(|s| s.list().unwrap_or_default());
    all.map(|found| (found.id.clone(), found)).collect()
}

fn save_location(db: &mut Writer, chat: &Chat, source: &Source, location: &str) -> Result<()> {
    db.save(&Save {
        chat: Some(chat.id),
        details: &chat.details,
        originals: &[Original {
            id: source.id.clone(),
            location: location.to_owned(),
            read_up_to: source.read_up_to.clone(),
            tokens: source.tokens,
        }],
        text: Text::Append(&[]),
        active: Default::default(),
    })?;
    Ok(())
}

#[cfg(test)]
#[path = "clean_tests.rs"]
mod tests;
