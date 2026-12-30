use crate::selection::Selection;
use anyhow::{bail, Context, Result};
use extract::{Found, Originals, Reading};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use store::{
    Activity, App, Chat, Details, Entry, Filter, Original, Reader, Save, Source, SourceId, Text,
    Writer,
};

#[derive(Debug, Default, PartialEq)]
pub struct UnreadableKinds(BTreeMap<App, BTreeSet<String>>);

impl UnreadableKinds {
    pub fn add(&mut self, app: App, kinds: &BTreeSet<String>) {
        if !kinds.is_empty() {
            self.0.entry(app).or_default().extend(kinds.iter().cloned());
        }
    }

    pub fn append(&mut self, other: Self) {
        for (app, kinds) in other.0 {
            self.add(app, &kinds);
        }
    }

    pub fn notes(&self) -> impl Iterator<Item = String> + '_ {
        self.0.iter().map(|(app, kinds)| {
            let app = match app {
                App::Claude => "Claude Code",
                App::Codex => "Codex",
                App::OpenCode => "OpenCode",
                App::T3 => "T3 Code",
            };
            let kinds: Vec<_> = kinds.iter().map(String::as_str).collect();
            format!(
                "{app} may have changed how it stores chats. This version of yapstash can't read \
                 some of the words in them. LogTrim keeps chats with unverified records. \
                 What it doesn't know: {}",
                kinds.join(", ")
            )
        })
    }
}

#[derive(Debug, Default)]
pub struct Saved {
    pub chats: usize,
    pub originals: usize,
    pub entries: usize,
    pub changed: usize,
    pub gone: usize,
    pub deleted: usize,
    pub failed: Vec<String>,
    pub notes: Vec<String>,
    pub unknown: UnreadableKinds,
}

#[cfg(test)]
pub fn run(db: &mut Writer, stores: &[Box<dyn Originals>], now: i64) -> Result<Saved> {
    run_with_priority(db, stores, now, false, &Selection::default())
}

pub fn run_with_priority(
    db: &mut Writer,
    stores: &[Box<dyn Originals>],
    now: i64,
    background_large_copy: bool,
    selection: &Selection,
) -> Result<Saved> {
    let chats = db.chats()?;
    let deleted = chats.iter().filter(|c| c.deleted_at.is_some());
    let sources = db.sources()?;
    let mut run = Run {
        selection,
        named: deleted.filter_map(|c| c.details.started_by).collect(),
        chats: chats.into_iter().map(|c| (c.id, c)).collect(),
        of_chat: by_chat(&sources),
        saved: sources.into_iter().map(|s| (s.id.clone(), s)).collect(),
        db,
        there: BTreeMap::new(),
        threads: HashMap::new(),
        claimed: HashSet::new(),
        started: vec![],
        done: Saved::default(),
    };
    run.done.failed.clone_from(&selection.failed);
    run.done.notes.clone_from(&selection.notes);
    let listed = run.list(stores);
    if background_large_copy && run.there.len().max(run.saved.len()) >= 32 {
        let status = unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 19) };
        if status != 0 {
            eprintln!(
                "Could not lower CPU priority: {}",
                std::io::Error::last_os_error()
            );
        }
    }
    let unread = run.db.retry_unread()?;
    if unread != 0 {
        run.done.notes.push(format!(
            "`yapstash search --words` leaves out {unread} unreadable blocks"
        ));
    }
    for chat in run
        .chats
        .values()
        .filter(|c| c.deleted_at.is_none() && c.details.app == App::T3)
    {
        if let Err(e) = run.db.scan(chat.id, &Filter::default(), |_| Ok(true)) {
            run.done.failed.push(format!("chat {}: {e:#}", chat.id));
        }
    }
    run.read_threads();
    for group in run.conversations() {
        let name = group[0].clone();
        if let Err(e) = run.save(group) {
            run.fail(name, e);
        }
    }
    run.name_starters()?;
    let chats = run.db.chats()?;
    run.done.chats = chats.len();
    run.done.originals = run.db.sources()?.len();
    run.done.entries = run.db.live_t3_entries()?;
    run.find_gone(&listed, now)?;
    run.db.set_saved_at(now)?;
    Ok(run.done)
}

pub fn by_chat(sources: &[Source]) -> HashMap<i64, Vec<SourceId>> {
    let mut chats: HashMap<i64, Vec<SourceId>> = HashMap::new();
    for source in sources {
        chats
            .entry(source.chat)
            .or_default()
            .push(source.id.clone());
    }
    chats
}

fn dates(chat: &Chat) -> Activity {
    chat.started_at.into_iter().chain(chat.last_at).collect()
}

struct Run<'a> {
    selection: &'a Selection,
    db: &'a mut Writer,
    chats: HashMap<i64, Chat>,
    saved: HashMap<SourceId, Source>,
    of_chat: HashMap<i64, Vec<SourceId>>,
    named: HashSet<i64>,
    there: BTreeMap<SourceId, (&'a dyn Originals, Found)>,
    threads: HashMap<SourceId, Reading>,
    claimed: HashSet<SourceId>,
    started: Vec<(i64, SourceId)>,
    done: Saved,
}

pub struct Part {
    pub found: Found,
    pub reading: Reading,
}

pub fn merge_t3_threads(
    db: &Reader,
    parts: Vec<Part>,
    chats: &BTreeSet<i64>,
) -> Result<Vec<Entry>> {
    let read: HashSet<_> = parts.iter().map(|p| &p.found.id).collect();
    let mut threads = vec![];
    for chat in chats {
        let mut kept = vec![];
        db.scan(*chat, &Filter::default(), |entry| {
            let id = SourceId::of_reference(&entry.reference)?;
            if id.store == App::T3 && !read.contains(&id) {
                kept.push(entry);
            }
            Ok(true)
        })?;
        threads.push(kept);
    }
    threads.extend(
        parts
            .into_iter()
            .filter(|p| p.found.id.store == App::T3)
            .map(|p| p.reading.entries),
    );
    let mut ordered = vec![];
    for entries in threads {
        let mut time = i64::MIN;
        for entry in entries {
            time = time.max(entry.time);
            ordered.push((time, entry));
        }
    }
    ordered.sort_by_key(|(time, _)| *time);
    Ok(ordered.into_iter().map(|(_, entry)| entry).collect())
}

pub fn read_again(db: &mut Writer, chat: &Chat) -> Result<()> {
    let sources = db.sources_of(chat.id)?.into_iter();
    let originals: Vec<_> = sources
        .filter(|s| s.gone_at.is_none() && s.id.store == App::T3)
        .map(|s| Original {
            id: s.id,
            location: s.location,
            read_up_to: extract::invalidate_cursor(&s.read_up_to),
            tokens: s.tokens,
        })
        .collect();
    db.save(&Save {
        chat: Some(chat.id),
        details: &chat.details,
        originals: &originals,
        text: Text::Append(&[]),
        active: Default::default(),
    })?;
    Ok(())
}

impl<'a> Run<'a> {
    fn fail(&mut self, what: impl std::fmt::Display, error: anyhow::Error) {
        self.done.failed.push(format!("{what}: {error:#}"));
    }

    fn list(&mut self, stores: &'a [Box<dyn Originals>]) -> Vec<&'a dyn Originals> {
        let mut listed = vec![];
        for store in stores.iter().map(|s| &**s) {
            if !self.selection.enabled(store.store()) && store.store() != App::T3 {
                continue;
            }
            match store.list() {
                Ok(all) => {
                    listed.push(store);
                    for found in all.into_iter().filter(|f| self.selection.includes(&f.id)) {
                        self.there.insert(found.id.clone(), (store, found));
                    }
                }
                Err(e) => self.fail(store.store(), e),
            }
        }
        let mut missing: BTreeMap<App, usize> = BTreeMap::new();
        for source in self.saved.values().filter(|s| s.gone_at.is_none()) {
            if self.selection.includes(&source.id)
                && stores.iter().all(|s| s.store() != source.id.store)
            {
                *missing.entry(source.id.store).or_default() += 1;
            }
        }
        for (store, saved) in missing {
            let what = format!(
                "{store}: it can't be found, though {saved} originals were saved from it. \
                 The saved chats stay as they are"
            );
            match store {
                App::T3 => self.done.failed.push(what),
                _ => self.done.notes.push(what),
            }
        }
        let (chats, saved, notes) = (&self.chats, &self.saved, &mut self.done.notes);
        self.there.retain(|id, _| {
            let deleted = saved
                .get(id)
                .is_some_and(|s| chats[&s.chat].deleted_at.is_some());
            if deleted {
                notes.push(format!("{id} is back, but its chat is already deleted"));
            }
            !deleted
        });
        listed
    }

    fn read(&mut self, id: &SourceId, resume: bool) -> Result<Part> {
        let (store, found) = &self.there[id];
        let mut found = found.clone();
        let saved = self.saved.get(id);
        let cursor = saved.filter(|_| resume).map(|s| s.read_up_to.as_str());
        let mut reading = self.selection.read(*store, &found, cursor, self.db)?;
        if self
            .selection
            .matches_project(reading.about.project.as_deref())
            || self.selection.excludes_claude(&found)
        {
            bail!("the project is now excluded");
        }
        if let Some(saved) = saved {
            if matches!(id.store, App::Claude | App::Codex) {
                reading.read_up_to.clone_from(&saved.read_up_to);
                reading.about.tokens = saved.tokens;
                if saved.checked_at.is_some()
                    && !self.claimed.contains(id)
                    && self.thread_missing(saved.chat)
                {
                    found.location.clone_from(&saved.location);
                }
            } else if id.store == App::OpenCode
                && !self.claimed.contains(id)
                && self.thread_missing(saved.chat)
            {
                if !reading.at_checkpoint(&saved.read_up_to) || reading.about.tokens != saved.tokens
                {
                    bail!("provider changed without a readable T3 owner. The previous checkpoint stays");
                }
                if saved.checked_at.is_some() {
                    found.location.clone_from(&saved.location);
                    reading.read_up_to.clone_from(&saved.read_up_to);
                }
            }
        }
        Ok(Part { found, reading })
    }

    fn thread_missing(&self, mut chat: i64) -> bool {
        let mut seen = HashSet::new();
        while seen.insert(chat) {
            let details = &self.chats[&chat].details;
            if details.app == App::T3 {
                return self.of_chat[&chat]
                    .iter()
                    .any(|id| id.store == App::T3 && !self.there.contains_key(id));
            }
            let Some(parent) = details.started_by else {
                return false;
            };
            chat = parent;
        }
        true
    }

    fn read_threads(&mut self) {
        let ids = self.there.keys().filter(|id| id.store == App::T3);
        for id in ids.cloned().collect::<Vec<_>>() {
            match self.read(&id, true) {
                Ok(part) => {
                    self.claimed
                        .extend(part.reading.about.same_chat.iter().cloned());
                    self.threads.insert(id, part.reading);
                }
                Err(e) => {
                    self.there.remove(&id);
                    self.fail(id, e);
                }
            }
        }
    }

    fn conversations(&self) -> Vec<Vec<SourceId>> {
        let ids: Vec<&SourceId> = self.there.keys().collect();
        let place: HashMap<&SourceId, usize> =
            ids.iter().enumerate().map(|(i, s)| (*s, i)).collect();
        let mut same: Vec<usize> = (0..ids.len()).collect();
        fn first(same: &[usize], mut i: usize) -> usize {
            while same[i] != i {
                i = same[i];
            }
            i
        }
        let mut join = |a: usize, b: usize| {
            let (a, b) = (first(&same, a), first(&same, b));
            same[a.max(b)] = a.min(b);
        };
        let mut chats: HashMap<i64, usize> = HashMap::new();
        for (i, id) in ids.iter().enumerate() {
            if let Some(saved) = self.saved.get(id) {
                join(*chats.entry(saved.chat).or_insert(i), i);
            }
            for other in self.threads.get(id).iter().flat_map(|t| &t.about.same_chat) {
                if let Some(other) = place.get(other) {
                    join(i, *other);
                }
            }
        }
        let mut groups: BTreeMap<usize, Vec<SourceId>> = BTreeMap::new();
        for (i, id) in ids.iter().enumerate() {
            groups
                .entry(first(&same, i))
                .or_default()
                .push((*id).clone());
        }
        groups.into_values().collect()
    }

    fn save(&mut self, group: Vec<SourceId>) -> Result<()> {
        let before: Vec<_> = group.iter().map(|id| self.saved.get(id)).collect();
        let joined = before
            .iter()
            .all(|s| s.is_some_and(|s| s.gone_at.is_none() && s.chat == before[0].unwrap().chat));
        let mut parts = vec![];
        for id in group {
            let part = match self.threads.remove(&id) {
                Some(reading) => Ok(Part {
                    found: self.there[&id].1.clone(),
                    reading,
                }),
                None => self.read(&id, joined),
            };
            match part {
                Ok(mut part) => {
                    if id.store != App::T3 {
                        for entry in part.reading.entries.drain(..) {
                            part.reading.active.add(entry.time);
                        }
                    }
                    let unknown = &part.reading.unknown;
                    self.done.unknown.add(part.found.id.store, unknown);
                    parts.push(part);
                }
                Err(e) => self.fail(id, e),
            }
        }
        let threads = parts.iter().filter(|p| p.found.id.store == App::T3);
        let changed = threads
            .clone()
            .any(|p| p.reading.whole || !p.reading.entries.is_empty());
        let shared = threads.count() > 1 || self.rest(&parts).iter().any(|s| s.id.store == App::T3);
        let replace = !joined || (changed && shared);
        if replace {
            for part in &mut parts {
                if part.found.id.store == App::T3 && !part.reading.whole {
                    *part = self.read(&part.found.id, false)?;
                }
            }
        }
        if parts.is_empty() {
            return Ok(());
        }

        let chats = self.chats_of(&parts);
        let mut named = chats.iter().copied().filter(|id| self.named.contains(id));
        let chat = named.next().or(chats.first().copied());
        if named.next().is_some() {
            let names: Vec<_> = parts.iter().map(|p| p.found.id.to_string()).collect();
            self.done.notes.push(format!(
                "{}: these belong together, but were saved apart and each started a chat that \
                 is deleted now. They stay apart",
                names.join(", ")
            ));
            let mut apart: BTreeMap<Option<i64>, Vec<SourceId>> = BTreeMap::new();
            for id in parts.into_iter().map(|p| p.found.id) {
                let own = self.saved.get(&id).map(|s| s.chat);
                apart.entry(own.or(chat)).or_default().push(id);
            }
            for group in apart.into_values() {
                self.save(group)?;
            }
            return Ok(());
        }
        let (details, starter) = self.details(&parts, &chats, chat)?;
        let originals: Vec<_> = parts
            .iter()
            .map(|p| Original {
                id: p.found.id.clone(),
                location: p.found.location.clone(),
                read_up_to: p.reading.read_up_to.clone(),
                tokens: p.reading.about.tokens,
            })
            .collect();
        let mut active = Activity::default();
        for part in &parts {
            if part.found.id.store == details.app {
                active.join(part.reading.active);
            }
        }
        let (whole, entries) = if replace {
            for source in self.rest(&parts) {
                if source.id.store == App::T3 {
                    active.join(dates(&self.chats[&source.chat]));
                }
            }
            (true, merge_t3_threads(self.db, parts, &chats)?)
        } else if let Some(thread) = parts.into_iter().find(|p| p.found.id.store == App::T3) {
            (thread.reading.whole, thread.reading.entries)
        } else {
            (false, vec![])
        };
        let (id, changed) = self.db.save_changes(&Save {
            chat,
            details: &details,
            originals: &originals,
            text: match whole {
                true => Text::Replace(&entries),
                false => Text::Append(&entries),
            },
            active,
        })?;
        self.done.changed += changed as usize;
        self.started.extend(starter.map(|s| (id, s)));
        Ok(())
    }

    fn chats_of(&self, parts: &[Part]) -> BTreeSet<i64> {
        let saved = parts.iter().filter_map(|p| self.saved.get(&p.found.id));
        saved.map(|s| s.chat).collect()
    }

    fn rest(&self, parts: &[Part]) -> Vec<&Source> {
        let chats = self.chats_of(parts);
        let all = chats.iter().flat_map(|chat| &self.of_chat[chat]);
        all.filter(|id| parts.iter().all(|p| p.found.id != **id))
            .map(|id| &self.saved[id])
            .collect()
    }

    fn details(
        &self,
        parts: &[Part],
        chats: &BTreeSet<i64>,
        chat: Option<i64>,
    ) -> Result<(Details, Option<SourceId>)> {
        let mut all = chats.iter().copied();
        let before = all
            .find(|id| self.chats[id].details.app == App::T3)
            .or(chat);
        let before = before.map(|id| self.db.chat(id)).transpose()?.flatten();
        let before = before.as_ref().map(|c| &c.details);
        let mut threads = parts.iter().filter(|p| p.found.id.store == App::T3);
        let thread = threads.next();
        if thread.is_none() {
            if let Some(saved) = before.filter(|d| d.app == App::T3) {
                return Ok((saved.clone(), None));
            }
        }
        let part = thread.unwrap_or(&parts[0]);
        let about = &part.reading.about;
        let starter = about.started_by.clone();
        let finished = thread.and(about.finished).and_then(|first| {
            threads.try_fold(first, |latest, part| {
                let other = part.reading.about.finished?;
                Some(if other.at > latest.at { other } else { latest })
            })
        });
        let details = Details {
            app: part.found.id.store,
            kind: about.kind,
            started_by: before
                .filter(|d| d.app == part.found.id.store && starter.is_some())
                .and_then(|d| d.started_by)
                .filter(|id| !chats.contains(id)),
            git: thread.map(|_| about.git.clone()).unwrap_or_default(),
            title: thread.and_then(|_| about.title.clone()),
            project: thread.and_then(|_| about.project.clone()),
            provider: thread.and_then(|_| about.provider.clone()),
            model: thread.and_then(|_| about.model.clone()),
            finished,
            tokens: thread.map(|_| about.tokens).unwrap_or_default(),
        };
        Ok((details, starter))
    }

    fn update_details(&mut self, id: i64, details: &Details) -> Result<()> {
        self.db.save(&Save {
            chat: Some(id),
            details,
            originals: &[],
            text: Text::Append(&[]),
            active: Default::default(),
        })?;
        Ok(())
    }

    fn name_starters(&mut self) -> Result<()> {
        for (id, starter) in std::mem::take(&mut self.started) {
            let Some(by) = self.db.source(&starter)?.map(|s| s.chat) else {
                continue;
            };
            let mut details = self
                .db
                .chat(id)?
                .context("the chat was just saved")?
                .details;
            if by == id || details.started_by == Some(by) {
                continue;
            }
            details.started_by = Some(by);
            self.update_details(id, &details)?;
        }
        Ok(())
    }

    fn check_last_finish(&mut self, store: &dyn Originals, source: &Source) -> Result<()> {
        let mut details = self.db.chat(source.chat)?.context("missing chat")?.details;
        let Some(saved) = details.finished else {
            return Ok(());
        };
        let finish = store.finish_after_removal(&source.id.id, saved)?;
        if finish != details.finished {
            details.finished = finish;
            self.update_details(source.chat, &details)?;
        }
        Ok(())
    }

    fn find_gone(&mut self, listed: &[&dyn Originals], now: i64) -> Result<()> {
        let saved = self.db.sources()?;
        let sides = self.db.side_chats()?;
        for store in listed {
            let there: HashSet<SourceId> = match store.list() {
                Ok(all) => all.into_iter().map(|f| f.id).collect(),
                Err(e) => {
                    self.fail(store.store(), e);
                    continue;
                }
            };
            let known = saved
                .iter()
                .filter(|s| s.id.store == store.store() && s.gone_at.is_none())
                .filter(|s| self.saved.contains_key(&s.id));
            let (still, missing): (Vec<_>, Vec<_>) =
                known.partition(|s| there.contains(&s.id) || self.there.contains_key(&s.id));
            let emptied = missing.iter().all(|s| s.checked_at.is_some());
            if still.is_empty() && !emptied {
                self.done.failed.push(format!(
                    "{}: none of the {} originals saved from it are there, so none was marked \
                     as gone",
                    store.store(),
                    missing.len()
                ));
                continue;
            }
            let mut hidden = 0;
            for source in missing {
                let found = Found {
                    id: source.id.clone(),
                    location: source.location.clone(),
                };
                match store.is_gone(&found) {
                    Ok(true) => {
                        if source.id.store == App::T3 && !sides.contains(&source.chat) {
                            if let Err(e) = self.check_last_finish(*store, source) {
                                self.fail(&source.id, e);
                                continue;
                            }
                        }
                        self.done.gone += 1;
                        self.done.deleted += self.db.mark_gone(&source.id, now)? as usize;
                    }
                    Ok(false) => hidden += 1,
                    Err(e) => self.fail(&source.id, e),
                }
            }
            if hidden > 0 {
                self.done.notes.push(format!(
                    "{}: {hidden} originals are missing together with the folder they were in, \
                     so they were not marked as gone",
                    store.store()
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "save_tests.rs"]
mod tests;
