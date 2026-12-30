use crate::{
    args::Search as Args,
    collect::{Part, Results},
    coverage,
    cursor::{self, Plan},
    history::{scan_without_copies, Chat, History},
    parallel::parallel,
    words, Filter, Row, Scope,
};
use anyhow::{bail, ensure, Result};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashSet},
    path::Path,
};
use store::{EntryKind, Found, Reader, Who};

type Emit<'a> = dyn FnMut(&mut Part, Row, Vec<usize>) -> Result<bool> + 'a;

struct Places {
    matches: Found,
    damaged: Found,
}

struct Search<'a> {
    filter: &'a Filter,
    places: Option<Places>,
}
impl Search<'_> {
    fn chat(&self, db: &Reader, chat: &Chat, resume: Option<&str>, out: &mut Part) -> Result<()> {
        if !chat.visible_in(db)? {
            return Ok(());
        }
        let mut skipping = resume;
        self.matches(db, chat, out, &mut |out, row, hits| {
            if skipping.is_some_and(|r| r != row.reference) {
                return Ok(true);
            }
            skipping = None;
            out.push(chat, row, hits, self.filter)
        })?;
        if skipping.is_some() {
            return self.chat(db, chat, None, out);
        }
        Ok(())
    }

    fn matches(&self, db: &Reader, chat: &Chat, out: &mut Part, emit: &mut Emit) -> Result<()> {
        let f = self.filter;
        if f.scope == Scope::Titles {
            return self.title(chat, out, emit);
        }
        let damaged = self.places.as_ref().map(|p| &p.damaged);
        let listed = match damaged.is_none_or(|f| f.chats().contains(&chat.id)) {
            true => find_damaged(db, chat, damaged, &mut out.damaged),
            false => Ok(()),
        };
        let found = self.places.as_ref().map(|p| &p.matches);
        if found.is_some_and(|f| !f.chats().contains(&chat.id)) {
            return listed;
        }
        scan_without_copies(db, chat, &f.saved(), found, |entry| {
            if f.replies && entry.who == Who::Agent {
                out.reply(entry.time);
                return Ok(true);
            }
            match f.hits(entry.time, &entry.text).filter(|_| f.hears(&entry)) {
                Some(hits) => emit(out, Row::said(entry), hits),
                None => Ok(true),
            }
        })?;
        listed
    }

    fn title(&self, chat: &Chat, out: &mut Part, emit: &mut Emit) -> Result<()> {
        let title = chat.about.title.as_deref().unwrap_or_default();
        let hits = self.filter.hits(chat.last_at, title);
        if let Some(hits) = hits.filter(|_| !title.trim().is_empty()) {
            emit(out, Row::title(chat), hits)?;
        }
        Ok(())
    }
}

pub fn find_damaged(
    db: &Reader,
    chat: &Chat,
    found: Option<&Found>,
    damaged: &mut BTreeSet<String>,
) -> Result<()> {
    let filter = store::Filter {
        who: vec![Who::Injected],
        kinds: vec![EntryKind::Message, EntryKind::Answer],
        ..store::Filter::default()
    };
    scan_without_copies(db, chat, &filter, found, |entry| {
        if entry.is_damaged() {
            damaged.insert(entry.reference);
        }
        Ok(true)
    })
}

pub fn select(
    history: &History,
    a: &Args,
    f: &Filter,
    mut ids: Option<HashSet<i64>>,
) -> Result<Vec<Chat>> {
    let mut named = vec![];
    let mut sources = HashSet::new();
    for name in &a.chat {
        let chat = history.resolve(name)?;
        if let Some(why) = f.refuses(a, &chat) {
            bail!("{} {why}", chat.key());
        }
        named.push(chat.id);
        sources.extend(chat.sources);
    }
    if let Some(name) = &a.started_by {
        let root = history.resolve(name)?;
        named.extend(history.descendants(&root)?.iter().map(|c| c.id));
        ensure!(!named.is_empty(), "{name} started no other chat");
    }
    if !named.is_empty() {
        named.retain(|id| ids.as_ref().is_none_or(|ids| ids.contains(id)));
        ids = Some(named.into_iter().collect());
    }
    let ids: Option<Vec<i64>> = ids.map(|ids| ids.into_iter().collect());
    let mut chats = history.chats(ids.as_deref())?;
    if !sources.is_empty() {
        for chat in &mut chats {
            chat.sources.retain(|s| sources.contains(s));
        }
    }
    chats.retain(|c| f.refuses(a, c).is_none());
    Ok(chats)
}

fn indexed_places(db: &Reader, f: &Filter) -> Option<Places> {
    Some(Places {
        matches: db.exact(&f.saved()).ok()??,
        damaged: db.damaged().ok()?,
    })
}

pub fn search(db: &Path, a: Args) -> Result<Value> {
    let mut f = Filter::for_search(&a)?;
    let aggregate = a.count || a.by_chat;
    ensure!(
        a.limit != Some(0),
        "--limit must be positive. Use --count for totals"
    );
    ensure!(
        !a.count || a.by_chat || a.limit.is_none(),
        "--count has no rows to limit"
    );
    ensure!(
        !aggregate || a.cursor.is_none(),
        "aggregates are exhaustive and do not use a cursor"
    );
    if a.words {
        return words::search(db, &a, f);
    }
    let now = crate::now()?;
    let history = History::open(db)?;
    let looks_in_many_chats =
        f.scope == Scope::Messages && f.pattern.is_some() && a.chat.is_empty();
    let places = match looks_in_many_chats {
        true => indexed_places(&history.db, &f),
        false => None,
    };
    let ids = places.as_ref().map(|p| {
        let all = [&p.matches, &p.damaged];
        all.iter().flat_map(|f| f.chats()).copied().collect()
    });
    let chats = select(&history, &a, &f, ids)?;
    let mut results = Results::new(&a, &f);
    let token = &a.cursor;
    let tag = cursor::page_tag(&a);
    let plan = match token {
        Some(token) => Plan::decode(&tag, token, &chats)?,
        None => Plan::fresh(&chats, now),
    };
    if token.is_some() && f.scope != Scope::Titles {
        f.hi = f.hi.min(plan.until());
    }
    let search = Search { filter: &f, places };
    let mut next = None;
    let mut at = 0;
    let mut step = if aggregate {
        usize::MAX
    } else {
        history.budget.threads
    };
    'pages: while at < plan.order.len() {
        let batch = &plan.order[at..plan.order.len().min(at.saturating_add(step))];
        let first = at == 0;
        let found = parallel(
            &history.budget,
            batch.len(),
            |_| 0,
            || Reader::open(db),
            |db, i| {
                let mut part = results.part();
                let resume = plan.resume.as_deref().filter(|_| first && i == 0);
                let chat = &chats[batch[i]];
                let read = search.chat(db, chat, resume, &mut part);
                (part, read)
            },
        )?;
        for (&i, (part, read)) in batch.iter().zip(found) {
            if let Some(stop) = results.merge(&chats[i], part, &f)? {
                next = Some(plan.encode(&tag, &chats, at, stop)?);
                break 'pages;
            }
            if let Err(e) = read {
                results.skipped.add(&chats[i], e)?;
            }
            at += 1;
        }
        step = step.saturating_mul(4).min(256);
    }
    let about = coverage(&history.db)?;
    results.finish(about, &f, token.is_some(), next)
}
