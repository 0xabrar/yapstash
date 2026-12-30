use super::*;
use anyhow::ensure;
use extract::About;
use std::{
    cell::{Cell, RefCell},
    fs,
    panic::{catch_unwind, AssertUnwindSafe},
    rc::Rc,
};
use store::{ChatKind, Entry, EntryKind, Reader, Tokens, Who};

const UNSAVED_TOOL_CALL: &str = "(used a tool)";

struct Fake {
    store: App,
    all: RefCell<BTreeMap<String, (About, Vec<Entry>)>>,
    works: Cell<bool>,
    knows: Cell<bool>,
    damaged: RefCell<HashSet<String>>,
    left: Rc<Cell<usize>>,
}

struct Handle(Rc<Fake>);

impl Originals for Handle {
    fn store(&self) -> App {
        self.0.store
    }
    fn list(&self) -> Result<Vec<Found>> {
        ensure!(self.0.works.get(), "it can't be opened");
        let all = self.0.all.borrow();
        let found = all.keys().map(|id| Found {
            id: SourceId::new(self.0.store, id),
            location: id.clone(),
        });
        Ok(found.collect())
    }
    fn log_metadata(&self, original: &Found) -> Result<extract::LogMetadata> {
        let reading = self.read(original, None)?;
        Ok(extract::LogMetadata {
            kind: reading.about.kind,
            started_by: reading.about.started_by,
            project: reading.about.project,
            split_from: reading.split_from,
        })
    }
    fn read(&self, original: &Found, read_up_to: Option<&str>) -> Result<Reading> {
        let left = self.0.left.get();
        assert!(left > 0, "stopped");
        self.0.left.set(left - 1);
        ensure!(
            !self.0.damaged.borrow().contains(&original.id.id),
            "damaged"
        );
        let (about, entries) = self.0.all.borrow()[&original.id.id].clone();
        let from = read_up_to
            .filter(|n| !n.is_empty())
            .map_or(0, |n| n.parse().unwrap());
        let (acted, said): (Vec<_>, Vec<_>) = entries[from..]
            .iter()
            .cloned()
            .partition(|e| e.text == UNSAVED_TOOL_CALL);
        let acted = acted.iter().filter(|e| e.copied_from.is_none());
        Ok(Reading {
            superseded: vec![],
            unknown: Default::default(),
            places: entries[from..]
                .iter()
                .map(|entry| extract::Place {
                    id: entry.time.to_string(),
                    line: entry.reference.clone(),
                    copy_of: entry
                        .copied_from
                        .clone()
                        .map(|parent| (parent, entry.time.to_string())),
                })
                .collect(),
            split_from: entries.iter().find_map(|entry| entry.copied_from.clone()),
            ran: vec![],
            active: acted.map(|e| e.time).collect(),
            entries: said,
            whole: from == 0,
            lines: None,
            read_up_to: entries.len().to_string(),
            about,
        })
    }
    fn is_gone(&self, _: &Found) -> Result<bool> {
        Ok(self.0.knows.get())
    }
}

struct World {
    dir: tempfile::TempDir,
    stores: Vec<Rc<Fake>>,
    left: Rc<Cell<usize>>,
    without: Option<App>,
}

impl World {
    fn new() -> Self {
        let left = Rc::new(Cell::new(usize::MAX));
        let stores = [App::T3, App::Claude, App::Codex, App::OpenCode].map(|store| {
            Rc::new(Fake {
                store,
                all: RefCell::default(),
                works: Cell::new(true),
                knows: Cell::new(true),
                damaged: RefCell::default(),
                left: left.clone(),
            })
        });
        Self {
            dir: tempfile::tempdir().unwrap(),
            stores: stores.into(),
            left,
            without: None,
        }
    }

    fn store(&self, app: App) -> &Fake {
        self.stores.iter().find(|s| s.store == app).unwrap()
    }

    fn path(&self) -> std::path::PathBuf {
        self.dir.path().join("chats.db")
    }

    fn add(&self, original: &(SourceId, About, Vec<Entry>)) {
        let (id, about, entries) = original.clone();
        let mut all = self.store(id.store).all.borrow_mut();
        all.insert(id.id, (about, entries));
    }

    fn remove(&self, id: &str) {
        let id: SourceId = id.parse().unwrap();
        self.store(id.store).all.borrow_mut().remove(&id.id);
    }

    fn say(&self, id: &str, entry: Entry) {
        let id: SourceId = id.parse().unwrap();
        let mut all = self.store(id.store).all.borrow_mut();
        all.get_mut(&id.id).unwrap().1.push(entry);
    }

    fn save(&self) -> Result<Saved> {
        let there = self.stores.iter().filter(|s| Some(s.store) != self.without);
        let stores: Vec<Box<dyn Originals>> =
            there.map(|s| Box::new(Handle(s.clone())) as _).collect();
        run(&mut Writer::open(&self.path())?, &stores, 100)
    }

    fn saved(&self) -> Result<Vec<Kept>> {
        let db = Reader::open(&self.path())?;
        let sources = db.sources()?;
        let of = |chat: i64| -> Vec<(String, bool)> {
            let of = sources.iter().filter(|s| s.chat == chat);
            of.map(|s| (s.id.to_string(), s.gone_at.is_some()))
                .collect()
        };
        let mut all = vec![];
        for chat in db.chats()? {
            let mut entries = vec![];
            db.scan(chat.id, &Filter::default(), |e| {
                entries.push(e);
                Ok(true)
            })?;
            let mut details = chat.details;
            let started_by = details.started_by.take().map(of);
            all.push(Kept {
                dates: (chat.started_at, chat.last_at),
                sources: of(chat.id),
                deleted: chat.deleted_at.is_some(),
                details,
                started_by,
                entries,
            });
        }
        all.sort_by(|a, b| a.sources.cmp(&b.sources));
        Ok(all)
    }
}

#[derive(Debug, PartialEq, Clone)]
struct Kept {
    dates: (Option<i64>, Option<i64>),
    sources: Vec<(String, bool)>,
    deleted: bool,
    details: Details,
    started_by: Option<Vec<(String, bool)>>,
    entries: Vec<Entry>,
}

impl Kept {
    fn texts(&self) -> Vec<&str> {
        self.entries.iter().map(|e| &e.text[..]).collect()
    }
}

fn entry(id: &str, n: i64, who: Who, text: &str) -> Entry {
    Entry {
        reference: format!("{id}.{n}"),
        time: n * 1000,
        who,
        to: None,
        kind: EntryKind::Message,
        text: text.into(),
        queued: false,
        copied_from: None,
        native_id: None,
        same_as: vec![],
    }
}

fn original(id: &str, entries: &[(i64, Who, &str)]) -> (SourceId, About, Vec<Entry>) {
    let source: SourceId = id.parse().unwrap();
    let about = About {
        git: Default::default(),
        kind: ChatKind::Main,
        title: Some(format!("Title of {id}")),
        project: None,
        provider: Some(source.store.to_string()),
        model: Some("large".into()),
        started_by: None,
        same_chat: vec![],
        finished: None,
        tokens: Tokens {
            output: if source.store == App::T3 { 0 } else { 10 },
            ..Tokens::default()
        },
    };
    let entries = entries
        .iter()
        .map(|(n, who, text)| entry(id, *n, *who, text));
    (source, about, entries.collect())
}

fn conversation() -> Vec<(SourceId, About, Vec<Entry>)> {
    use Who::{Agent, AgentBrief, Human, Injected};
    let report = "The report of the delegate, which the thread and its log both have as well";
    let notice = format!("Task finished:\n{report}");
    let mut thread = original(
        "t3:main",
        &[
            (1, Human, "Start"),
            (2, Agent, "A thought"),
            (5, Agent, report),
            (6, Human, "Now in Codex"),
            (7, Agent, "Done"),
        ],
    );
    thread.1.same_chat = vec![
        SourceId::new(App::Claude, "log"),
        SourceId::new(App::Codex, "log"),
    ];
    thread.1.model = Some("vendor/small".into());
    thread.2[2].to = Some("t3:main".into());
    let mut shown = entry("t3:main", 3, Agent, "Here it is");
    shown.kind = EntryKind::Shown;
    thread.2.insert(2, shown.clone());
    let mut claude = original("claude:log", &[(1, Human, "Start"), (5, Injected, &notice)]);
    shown.reference = "claude:log.3".into();
    claude.2.insert(1, shown);
    let mut codex = original(
        "codex:log",
        &[(6, Human, "Now in Codex"), (7, Agent, "Done")],
    );
    codex.1.model = Some("small".into());
    let mut delegate = original("t3:child", &[(4, AgentBrief, "Look"), (5, Agent, report)]);
    delegate.1.kind = ChatKind::Delegate;
    delegate.1.started_by = Some(SourceId::new(App::T3, "main"));
    delegate.1.same_chat = vec![SourceId::new(App::OpenCode, "ses")];
    let mut session = original(
        "opencode:ses",
        &[(4, AgentBrief, "Look"), (5, Agent, report)],
    );
    session.1.kind = ChatKind::Subagent;
    let mut fork = original(
        "claude:fork",
        &[(1, Human, "Start"), (8, Human, "Another way")],
    );
    fork.2[0].copied_from = Some(SourceId::new(App::Claude, "log"));
    for (a, b) in [(0, 0), (2, 1)] {
        let kind = thread.2[a].kind.as_str();
        let key =
            serde_json::json!(["claude:log", format!("c{a}"), kind == "shown", kind]).to_string();
        thread.2[a].native_id = Some(key.clone());
        claude.2[b].native_id = Some(key);
    }
    for (i, (left, right)) in thread.2[4..].iter_mut().zip(&mut codex.2).enumerate() {
        let key = serde_json::json!(["codex:log", format!("m{i}"), false, "message"]).to_string();
        left.native_id = Some(key.clone());
        right.native_id = Some(key);
    }
    for (i, (left, right)) in delegate.2.iter_mut().zip(&mut session.2).enumerate() {
        let key =
            serde_json::json!(["opencode:ses", format!("a{i}"), false, "message"]).to_string();
        left.native_id = Some(key.clone());
        right.native_id = Some(key);
    }
    let used = |log: &mut Vec<Entry>, at: usize, copied: Option<SourceId>, time| {
        let mut tool = entry("used", time, Agent, UNSAVED_TOOL_CALL);
        tool.copied_from = copied;
        log.insert(at, tool);
    };
    used(&mut claude.2, 0, None, 0);
    used(&mut codex.2, 2, None, 12);
    used(&mut fork.2, 0, Some(SourceId::new(App::Claude, "log")), 0);
    used(&mut fork.2, 3, None, 9);
    vec![thread, claude, codex, delegate, session, fork]
}

#[test]
fn a_live_thread_continues_without_updating_provider_checkpoints() -> Result<()> {
    let world = World::new();
    let shared = original("claude:shared", &[(1, Who::Human, "Shared")]);
    let separate = original("claude:separate", &[(1, Who::Human, "Separate")]);
    let mut first = original("t3:first", &[(1, Who::Human, "First")]);
    let mut second = original("t3:second", &[(2, Who::Human, "Second")]);
    first.1.same_chat = vec![shared.0.clone(), separate.0.clone()];
    second.1.same_chat = vec![shared.0.clone()];
    for source in [&first, &second, &shared, &separate] {
        world.add(source);
    }
    assert!(world.save()?.failed.is_empty());
    world.remove("t3:first");
    for id in ["t3:second", "claude:shared", "claude:separate"] {
        world.say(id, entry(id, 3, Who::Agent, "Continued"));
    }
    let saved = world.save()?;
    assert!(saved.failed.is_empty(), "{saved:?}");
    let db = Reader::open(&world.path())?;
    assert!(db.source(&shared.0)?.unwrap().read_up_to.is_empty());
    assert!(db.source(&separate.0)?.unwrap().read_up_to.is_empty());
    assert_eq!(world.saved()?[0].texts(), ["First", "Second", "Continued"]);
    Ok(())
}

#[test]
fn a_rewind_after_the_provider_log_is_gone_keeps_only_the_t3_revision() -> Result<()> {
    let world = World::new();
    let mut thread = original("t3:thread", &[(1, Who::Human, "blue")]);
    let mut log = original("claude:log", &[(1, Who::Human, "blue")]);
    thread.1.same_chat.push(log.0.clone());
    let key = serde_json::json!(["claude:log", "prompt", false, "message"]).to_string();
    thread.2[0].native_id = Some(key.clone());
    log.2[0].native_id = Some(key);
    world.add(&thread);
    world.add(&log);
    world.add(&original("claude:other", &[(3, Who::Human, "other")]));
    world.save()?;
    let before = world.saved()?;
    assert_eq!(before[0].texts(), ["blue"]);
    assert!(before[0].entries[0].same_as.is_empty());
    read_again(
        &mut Writer::open(&world.path())?,
        &Reader::open(&world.path())?.chats()?[0],
    )?;

    world.remove("claude:log");
    thread.2 = vec![
        entry("t3:thread", 2, Who::Human, "green"),
        entry("t3:thread", 3, Who::Agent, "done"),
    ];
    world.add(&thread);
    for _ in 0..2 {
        let done = world.save()?;
        assert!(done.failed.is_empty(), "{done:?}");
        let saved = world.saved()?;
        assert!(saved[0].sources.contains(&("claude:log".into(), true)));
        assert_eq!(saved[0].texts(), ["green", "done"]);
        assert_eq!(saved[0].entries[0].reference, "t3:thread.2");
    }
    Ok(())
}

#[test]
fn only_t3_supplies_chat_text_metadata_and_dates() -> Result<()> {
    let world = World::new();
    conversation().iter().for_each(|o| world.add(o));
    let done = world.save()?;
    assert_eq!((done.chats, done.originals, done.entries), (3, 6, 8));
    assert!(done.failed.is_empty() && done.notes.is_empty(), "{done:?}");
    let saved = world.saved()?;
    let [fork, main, child] = &saved[..] else {
        panic!("{saved:#?}")
    };
    assert!(fork.entries.is_empty());
    assert!(fork.details.title.is_none() && fork.details.project.is_none());
    assert!(fork.details.provider.is_none() && fork.details.model.is_none());
    assert_eq!(fork.details.tokens, Tokens::default());
    let report = "The report of the delegate, which the thread and its log both have as well";
    assert_eq!(
        main.texts(),
        [
            "Start",
            "A thought",
            "Here it is",
            report,
            "Now in Codex",
            "Done"
        ]
    );
    assert_eq!(main.dates, (Some(1000), Some(7000)));
    assert_eq!(fork.dates, (None, None));
    assert_eq!(main.sources.len(), 3);
    assert_eq!(main.details.title.as_deref(), Some("Title of t3:main"));
    assert_eq!(main.details.provider.as_deref(), Some("t3"));
    assert_eq!(main.details.model.as_deref(), Some("vendor/small"));
    assert_eq!(main.details.tokens.output, 0);
    assert_eq!(child.texts().len(), 2);
    assert_eq!(child.details.kind, ChatKind::Delegate);
    assert_eq!(child.started_by.as_ref(), Some(&main.sources));

    let again = world.save()?;
    assert_eq!((again.entries, again.changed), (8, 0));
    assert_eq!(world.saved()?, saved);
    Ok(())
}

#[test]
fn standalone_codex_messages_and_tools_do_not_supply_dates() -> Result<()> {
    let world = World::new();
    world.add(&original("codex:log", &[(3, Who::Human, "Go")]));
    world.save()?;
    let used = |n| {
        let tool = entry("codex:log", n, Who::Agent, UNSAVED_TOOL_CALL);
        world.say("codex:log", tool);
    };
    used(7);
    used(5);
    let done = world.save()?;
    assert_eq!((done.changed, done.entries), (0, 0));
    let saved = world.saved()?;
    assert_eq!(saved[0].dates, (None, None));
    assert!(saved[0].entries.is_empty());
    assert_eq!(world.save()?.changed, 0);
    world.say("codex:log", entry("codex:log", 6, Who::Agent, "Done"));
    world.save()?;
    assert_eq!(world.saved()?, saved);
    Ok(())
}

#[test]
fn hidden_provider_activity_includes_messages_and_tools() -> Result<()> {
    let world = World::new();
    world.add(&original("t3:main", &[(1, Who::Human, "Go")]));
    let mut session = original(
        "opencode:log",
        &[
            (2, Who::Injected, "Go"),
            (3, Who::Agent, UNSAVED_TOOL_CALL),
            (5, Who::Agent, "Done"),
        ],
    );
    session.2[0].copied_from = Some(SourceId::new(App::T3, "main"));
    world.add(&session);
    world.save()?;
    let saved = world.saved()?;
    assert!(saved[0].entries.is_empty());
    assert_eq!(saved[0].dates, (Some(2000), Some(5000)));
    Ok(())
}

#[test]
fn the_order_originals_come_in_does_not_matter() -> Result<()> {
    let all = conversation();
    let world = World::new();
    all.iter().for_each(|o| world.add(o));
    world.save()?;
    let expected = world.saved()?;
    let mut orders = vec![vec![]];
    for n in 0..all.len() {
        let longer = orders.iter().flat_map(|order: &Vec<usize>| {
            (0..=order.len()).map(move |at| {
                let mut order = order.clone();
                order.insert(at, n);
                order
            })
        });
        orders = longer.collect();
    }
    for order in orders.iter().step_by(11) {
        let world = World::new();
        for n in order {
            world.add(&all[*n]);
            world.save()?;
        }
        assert_eq!(world.saved()?, expected, "{order:?}");
    }
    Ok(())
}

#[test]
fn chats_that_grow_stay_the_same_as_when_saved_at_once() -> Result<()> {
    let all = conversation();
    let (grows, whole) = (World::new(), World::new());
    for n in 1..=5 {
        for (id, about, entries) in &all {
            whole.add(&(id.clone(), about.clone(), entries.clone()));
            let part = entries.iter().take(n).cloned().collect();
            grows.add(&(id.clone(), about.clone(), part));
        }
        grows.save()?;
    }
    for (id, about, entries) in &all {
        grows.add(&(id.clone(), about.clone(), entries.clone()));
    }
    grows.save()?;
    whole.save()?;
    assert_eq!(grows.saved()?, whole.saved()?);
    Ok(())
}

#[test]
fn the_next_save_finishes_one_that_was_interrupted() -> Result<()> {
    let all = conversation();
    let world = World::new();
    all.iter().for_each(|o| world.add(o));
    world.save()?;
    let expected = world.saved()?;
    for reads in 0.. {
        let world = World::new();
        all[1..4].iter().for_each(|o| world.add(o));
        world.save()?;
        all.iter().for_each(|o| world.add(o));
        world.left.set(reads);
        let stopped = catch_unwind(AssertUnwindSafe(|| world.save())).is_err();
        world.left.set(usize::MAX);
        world.save()?;
        assert_eq!(world.saved()?, expected, "stopped after {reads} reads");
        if !stopped {
            assert!(reads > 5);
            break;
        }
    }
    Ok(())
}

#[test]
fn a_chat_is_deleted_when_its_last_original_is_gone() -> Result<()> {
    let world = World::new();
    conversation().iter().for_each(|o| world.add(o));
    world.save()?;
    let before = world.saved()?;
    world.add(&original("codex:other", &[(1, Who::Human, "Else")]));
    world.save()?;

    world.remove("t3:main");
    world.remove("codex:log");
    let done = world.save()?;
    assert_eq!((done.gone, done.deleted), (2, 0));
    let half = world.saved()?;
    assert_eq!(half[1].entries, before[1].entries);
    assert_eq!(half[1].details, before[1].details);

    world.say("claude:log", entry("claude:log", 9, Who::Human, "More"));
    world.save()?;
    let more = world.saved()?;
    assert_eq!(more[1].entries, before[1].entries);
    assert_eq!(more[1].details, before[1].details);

    world.remove("claude:log");
    let done = world.save()?;
    assert_eq!((done.gone, done.deleted), (1, 1));
    let gone = world.saved()?;
    assert!(gone[1].deleted);
    assert_eq!(gone[1].entries, more[1].entries);

    world.add(&original("claude:log", &[(1, Who::Human, "Changed")]));
    let done = world.save()?;
    assert_eq!((done.notes.len(), done.failed.len()), (1, 0));
    assert_eq!(world.saved()?, gone);
    Ok(())
}

#[test]
fn an_original_that_comes_back_is_part_of_its_chat_again() -> Result<()> {
    let all = conversation();
    let world = World::new();
    all.iter().for_each(|o| world.add(o));
    world.save()?;
    let before = world.saved()?;
    world.remove("t3:main");
    world.save()?;
    world.say("codex:log", entry("codex:log", 9, Who::Human, "More"));
    world.save()?;
    world.add(&all[0]);
    world.say("t3:main", entry("t3:main", 9, Who::Human, "More"));
    world.save()?;
    let after = world.saved()?;
    assert_eq!(after[1].sources, before[1].sources);
    assert_eq!(after[1].entries[..6], before[1].entries);
    assert_eq!(after[1].texts()[6..], ["More"]);
    Ok(())
}

#[test]
fn nothing_is_marked_as_gone_unless_it_is_certain() -> Result<()> {
    let world = World::new();
    conversation().iter().for_each(|o| world.add(o));
    world.save()?;
    let before = world.saved()?;
    let unchanged = |world: &World, why: &str| -> Result<()> {
        let done = world.save()?;
        assert_eq!((done.gone, done.failed.len()), (0, 1), "{why}: {done:?}");
        assert!(done.failed[0].starts_with("claude"), "{:?}", done.failed);
        assert_eq!(world.saved()?, before, "{why}");
        Ok(())
    };

    world.store(App::Claude).works.set(false);
    unchanged(&world, "the store can't be opened")?;
    world.store(App::Claude).works.set(true);
    let all = world.store(App::Claude).all.take();
    unchanged(&world, "it is suddenly empty")?;
    *world.store(App::Claude).all.borrow_mut() = all;
    world
        .store(App::Claude)
        .damaged
        .borrow_mut()
        .insert("log".into());
    let done = world.save()?;
    assert_eq!((done.gone, done.failed.len()), (0, 1), "{done:?}");
    assert!(done.failed[0].starts_with("claude:log"));
    assert_eq!(world.saved()?, before);
    world.store(App::Claude).damaged.borrow_mut().clear();
    world.save()?;
    assert_eq!(world.saved()?, before);

    world.store(App::Claude).knows.set(false);
    world.remove("claude:fork");
    let done = world.save()?;
    assert_eq!((done.gone, done.notes.len()), (0, 1));
    assert_eq!(world.saved()?, before);
    Ok(())
}

#[test]
fn a_removed_provider_is_a_note_and_a_removed_t3_is_a_failure() -> Result<()> {
    for (app, notes, failed) in [
        (App::Claude, 1, 0),
        (App::Codex, 1, 0),
        (App::OpenCode, 1, 0),
        (App::T3, 0, 1),
    ] {
        let mut world = World::new();
        conversation().iter().for_each(|o| world.add(o));
        world.add(&original("opencode:own", &[(9, Who::Human, "Hi")]));
        world.save()?;
        let before = world.saved()?;
        world.without = Some(app);
        for _ in 0..2 {
            let done = world.save()?;
            assert_eq!((done.gone, done.deleted), (0, 0), "{app}: {done:?}");
            assert_eq!(
                (done.notes.len(), done.failed.len()),
                (notes, failed),
                "{app}: {done:?}"
            );
            let said = done.notes.iter().chain(&done.failed).next().unwrap();
            assert!(said.starts_with(&format!("{app}: it can't be found")));
            assert_eq!(world.saved()?, before, "{app}");
        }
        world.without = None;
        let done = world.save()?;
        assert!(done.notes.is_empty() && done.failed.is_empty(), "{done:?}");
        assert_eq!(world.saved()?, before, "{app}: it is back");
    }
    Ok(())
}

#[test]
fn a_new_original_does_not_make_the_missing_ones_gone() -> Result<()> {
    for app in [App::T3, App::Claude, App::Codex, App::OpenCode] {
        let world = World::new();
        conversation().iter().for_each(|o| world.add(o));
        world.save()?;
        world.store(app).all.take();
        world.add(&original(&format!("{app}:new"), &[(9, Who::Human, "Hi")]));
        let done = world.save()?;
        assert_eq!((done.gone, done.deleted), (0, 0), "{app}");
        assert_eq!(done.failed.len(), 1, "{app}: {done:?}");
        assert_eq!(done.chats, 4, "{app}: the new one is saved");
    }
    Ok(())
}

#[test]
fn a_thread_that_comes_while_its_store_is_broken_is_joined_later() -> Result<()> {
    let all = conversation();
    let world = World::new();
    world.store(App::T3).works.set(false);
    all.iter().for_each(|o| world.add(o));
    assert_eq!(world.save()?.failed.len(), 1);
    assert_eq!(world.saved()?.len(), 4);
    world.store(App::T3).works.set(true);
    world
        .store(App::Codex)
        .damaged
        .borrow_mut()
        .insert("log".into());
    assert_eq!(world.save()?.failed.len(), 1);
    world.store(App::Codex).damaged.borrow_mut().clear();
    world.save()?;

    let expected = World::new();
    all.iter().for_each(|o| expected.add(o));
    expected.save()?;
    assert_eq!(world.saved()?, expected.saved()?);
    Ok(())
}

#[test]
fn a_chat_that_a_deleted_one_names_is_the_one_that_stays() -> Result<()> {
    let world = World::new();
    let all = conversation();
    world.add(&all[1]);
    world.save()?;
    world.add(&all[2]);
    let mut child = original("claude:child", &[(8, Who::Agent, "Counted")]);
    child.1.kind = ChatKind::Subagent;
    child.1.started_by = Some(SourceId::new(App::Codex, "log"));
    world.add(&child);
    world.save()?;
    world.remove("claude:child");
    assert_eq!(world.save()?.deleted, 1);
    world.add(&all[0]);
    let done = world.save()?;
    assert!(done.failed.is_empty(), "{done:?}");
    let saved = world.saved()?;
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0].started_by.as_ref(), Some(&saved[1].sources));
    assert_eq!(saved[1].sources.len(), 3);
    Ok(())
}

#[test]
fn a_chat_still_names_its_starter_when_that_one_is_joined_first() -> Result<()> {
    let world = World::new();
    let all = conversation();
    let mut child = original("opencode:child", &[(8, Who::Agent, "Counted")]);
    child.1.kind = ChatKind::Subagent;
    child.1.started_by = Some(SourceId::new(App::Codex, "log"));
    for original in [&all[1], &all[2], &child] {
        world.add(original);
        world.save()?;
    }
    world.add(&all[0]);
    world.say(
        "opencode:child",
        entry("opencode:child", 9, Who::Agent, "More"),
    );
    let done = world.save()?;
    assert!(done.failed.is_empty(), "{done:?}");
    let saved = world.saved()?;
    assert!(saved[1].entries.is_empty());
    assert_eq!(saved[1].started_by.as_ref(), Some(&saved[0].sources));
    Ok(())
}

#[test]
fn a_damaged_chat_does_not_stop_the_others() -> Result<()> {
    let world = World::new();
    conversation().iter().for_each(|o| world.add(o));
    world.add(&original("t3:old", &[(1, Who::Human, "Old")]));
    world.save()?;
    world.remove("t3:old");
    assert_eq!(world.save()?.deleted, 1);
    let damage = |id: &str| -> Result<()> {
        let db = rusqlite::Connection::open(world.path())?;
        let id: SourceId = id.parse()?;
        db.execute_batch("DROP TRIGGER IF EXISTS blocks_update")?;
        let changed = db.execute(
            "UPDATE blocks SET body = x'00' WHERE chat_id =
                (SELECT chat_id FROM sources WHERE store = ?1 AND id = ?2)",
            (id.store.as_str(), id.id),
        )?;
        assert_eq!(changed, 1);
        Ok(())
    };
    damage("t3:old")?;
    let done = world.save()?;
    assert!(done.failed.is_empty(), "a deleted one: {done:?}");

    damage("t3:child")?;
    let unchanged = world.save()?;
    assert!(unchanged.failed.iter().any(|f| f.contains("chat")));
    for id in ["t3:child", "t3:main"] {
        world.say(id, entry(id, 9, Who::Human, "More"));
    }
    let done = world.save()?;
    assert!(done.failed.iter().any(|f| f.contains("chat")));
    assert_eq!(done.changed, 1);
    let db = Reader::open(&world.path())?;
    let log = db.source(&SourceId::new(App::T3, "main"))?.unwrap();
    let mut texts = vec![];
    db.scan(log.chat, &Filter::default(), |e| {
        texts.push(e.text);
        Ok(true)
    })?;
    assert_eq!(texts.last().map(String::as_str), Some("More"));
    Ok(())
}

#[test]
fn a_preexisting_provider_checkpoint_stays_intact_across_log_rewrites() -> Result<()> {
    let world = World::new();
    let folder = world.dir.path().join(".claude/projects/-test");
    fs::create_dir_all(&folder)?;
    let path = folder.join("example.jsonl");
    fs::write(&path, "invented provider text")?;
    let stores = extract::open(world.dir.path())?;
    let mut db = Writer::open(&world.path())?;
    assert!(run(&mut db, &stores, 100)?.failed.is_empty());
    let id = SourceId::new(App::Claude, "example");
    let source = db.source(&id)?.unwrap();
    assert!(source.read_up_to.is_empty());
    let chat = db.chat(source.chat)?.unwrap();
    let old = Original {
        id: id.clone(),
        location: source.location,
        read_up_to: r#"{"version":12,"byte":10,"lines":1,"check":"old"}"#.into(),
        tokens: Tokens {
            output: 42,
            ..Default::default()
        },
    };
    db.save(&Save {
        chat: Some(chat.id),
        details: &chat.details,
        originals: &[old],
        text: Text::Append(&[]),
        active: Default::default(),
    })?;
    db.mark_checked(&id, 150)?;
    let before = db.source(&id)?.unwrap();
    fs::write(path, "rewritten")?;
    let saved = run(&mut db, &stores, 200)?;
    assert!(saved.failed.is_empty(), "{saved:?}");
    assert_eq!(db.source(&id)?.unwrap(), before);
    assert!(world.saved()?[0].entries.is_empty());
    Ok(())
}

#[test]
fn only_the_redacted_thread_is_saved() -> Result<()> {
    let world = World::new();
    let key = format!("ghp_{}", "aB3dE6".repeat(6));
    let mut thread = original("t3:main", &[(1, Who::Human, &key)]);
    let mut log = original("claude:log", &[(1, Who::Human, &key)]);
    let identity = serde_json::json!(["claude:log", "one", false, "message"]).to_string();
    thread.2[0].native_id = Some(identity.clone());
    log.2[0].native_id = Some(identity);
    thread.1.same_chat.push(log.0.clone());
    thread.1.title = Some(key);
    world.add(&thread);
    world.add(&log);
    assert!(world.save()?.failed.is_empty());
    let chats = world.saved()?;
    assert_eq!(chats.len(), 1);
    assert!(chats[0].details.title.as_deref() == Some("[redacted]"));
    assert!(chats[0].texts() == ["[redacted]"]);
    assert!(chats[0].entries[0].same_as.is_empty());
    Ok(())
}

#[test]
fn scan_limits_leave_the_previous_copy_intact_and_other_chats_can_save() -> Result<()> {
    let world = World::new();
    world.add(&original("t3:one", &[(1, Who::Human, "before")]));
    world.save()?;
    world.say(
        "t3:one",
        entry("t3:one", 2, Who::Human, &"x".repeat((64 << 20) + 1)),
    );
    world.add(&original("t3:two", &[(3, Who::Human, "other")]));
    let saved = world.save()?;
    assert_eq!(saved.failed.len(), 1);
    let chats = world.saved()?;
    assert_eq!(chats.len(), 2);
    assert!(chats[0].texts() == ["before"]);
    assert!(chats[1].texts() == ["other"]);
    Ok(())
}

#[test]
fn filters_keep_damaged_chats_out_without_blocking_other_saves() -> Result<()> {
    let w = World::new();
    let good = original("claude:good", &[(1, Who::Human, "save me")]);
    w.add(&good);
    w.add(&original("codex:bad", &[(1, Who::Human, "damaged")]));
    w.store(App::Codex)
        .damaged
        .borrow_mut()
        .insert("bad".into());
    w.store(App::OpenCode).works.set(false);
    let stores: Vec<Box<dyn Originals>> = w
        .stores
        .iter()
        .map(|s| Box::new(Handle(s.clone())) as _)
        .collect();
    let mut db = Writer::open(&w.path())?;
    let config: crate::config::Config = toml::from_str("[sources]\nopencode = false")?;
    let selection = Selection::discover(w.dir.path(), &db, &stores, &config.sources)?;
    let saved = run_with_priority(&mut db, &stores, 100, false, &selection)?;
    assert_eq!(saved.failed.len(), 1, "{saved:?}");
    assert!(saved.failed[0].contains("codex:bad"));
    assert_eq!(db.sources()?.len(), 1);
    assert!(db.source(&good.0)?.is_some());
    Ok(())
}
