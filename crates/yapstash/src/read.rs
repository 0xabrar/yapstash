use crate::{
    about,
    args::Read,
    coverage, extend,
    history::{scan_without_copies, Chat, History},
    iso, render, Filter, Row,
};
use anyhow::{anyhow, ensure, Result};
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashSet},
    path::Path,
};
use store::Entry;

const LARGEST: usize = 8 << 20;

struct Target {
    chat: Chat,
    places: Vec<String>,
    said: Vec<Entry>,
}
impl Target {
    fn anchors(&self) -> Result<HashSet<usize>> {
        let at = |place: &String| {
            let is_there = |e: &Entry| e.reference == *place;
            self.said.iter().position(is_there)
        };
        self.places
            .iter()
            .map(|place| at(place).ok_or_else(|| missing(place)))
            .collect()
    }

    fn select(&self, a: &Read, f: &Filter, anchors: &HashSet<usize>) -> BTreeSet<usize> {
        let is_asked = |(at, entry): &(usize, &Entry)| {
            let in_time = f.hits(entry.time, "").is_some();
            anchors.contains(at) || in_time && f.hears(entry) && f.kinds.contains(&entry.kind)
        };
        let asked = self.said.iter().enumerate().filter(is_asked);
        let asked: Vec<usize> = asked.map(|(at, _)| at).collect();
        let mut selected = BTreeSet::new();
        for (n, at) in asked.iter().enumerate() {
            if anchors.contains(at) {
                let end = asked.len().min(n + a.after + 1);
                selected.extend(&asked[n.saturating_sub(a.before)..end]);
            } else if self.places.is_empty() {
                selected.insert(*at);
            }
        }
        let extra = a.last.map_or(0, |last| selected.len().saturating_sub(last));
        selected.into_iter().skip(extra).collect()
    }
}

pub fn read(db: &Path, a: &Read) -> Result<Value> {
    ensure!(
        a.before <= 1000 && a.after <= 1000 && a.last != Some(0),
        "use positive --last and context up to 1000"
    );
    let f = Filter::for_read(a)?;
    let history = History::open(db)?;
    let mut targets: Vec<Target> = vec![];
    for name in &a.places {
        let (chat, place) = match (history.resolve(name), name.rsplit_once('.')) {
            (Err(_), Some((name, place))) => {
                let chat = history.resolve(name)?;
                let place = format!("{}.{place}", chat.key());
                (chat, Some(place))
            }
            (found, _) => {
                let chat = found?;
                ensure!(
                    a.before + a.after == 0,
                    "--before and --after need a reference, such as t3:ID.N42. Use --last N for \
                     the end of a chat"
                );
                (chat, None)
            }
        };
        let same = |t: &&mut Target| {
            t.chat.sources == chat.sources && t.places.is_empty() == place.is_none()
        };
        if let Some(target) = targets.iter_mut().find(same) {
            target.places.extend(place);
            continue;
        }
        let mut target = Target {
            chat,
            places: place.into_iter().collect(),
            said: vec![],
        };
        let everything = store::Filter::default();
        scan_without_copies(&history.db, &target.chat, &everything, None, |entry| {
            target.said.push(entry);
            Ok(true)
        })?;
        targets.push(target);
    }

    let (mut rows, mut bytes, mut messages) = (vec![], 0, 0);
    for target in &targets {
        let anchors = target.anchors()?;
        for at in target.select(a, &f, &anchors) {
            messages += 1;
            if a.count {
                continue;
            }
            let row = Row::said(target.said[at].clone());
            let row = render(&target.chat, &row, a.chars.is_none(), &f)?;
            bytes += row["text"].as_str().map_or(0, str::len);
            ensure!(
                bytes <= LARGEST,
                "read exceeds 8 MiB. Use --last N, fewer references or --chars N"
            );
            rows.push(row);
        }
    }

    let mut out = coverage(&history.db)?;
    let mut chats: Vec<Value> = vec![];
    for target in &targets {
        let whole = targets
            .iter()
            .any(|t| t.chat.sources == target.chat.sources && t.places.is_empty());
        let chat = describe(&history, &target.chat, whole)?;
        if !chats.contains(&chat) {
            chats.push(chat);
        }
    }
    out["chats"] = json!(chats);
    out["complete"] = json!(true);
    out["returned"] = json!(rows.len());
    out["results"] = json!(rows);
    out["message_count"] = json!(messages);
    Ok(out)
}

fn describe(history: &History, chat: &Chat, whole: bool) -> Result<Value> {
    let brief = |chat: &Chat| {
        let mut brief = json!({ "chat": chat.key() });
        extend(&mut brief, about(chat));
        brief
    };
    let started = history.started(chat)?;
    let mut out = brief(chat);
    extend(
        &mut out,
        json!({
            "originals": [chat.key()],
            "started_at": chat.started_at.map(iso).transpose()?,
            "last_at": iso(chat.last_at)?,
            "deleted_at": iso(chat.deleted_at)?,
            "started_by": history.starter(chat)?.as_ref().map(brief),
            "started_count": started.len()
        }),
    );
    if whole {
        out["started"] = started.iter().map(brief).collect();
    }
    Ok(out)
}

fn missing(place: &str) -> anyhow::Error {
    anyhow!(
        "there is no {place}. Search for its words to get its reference. What a chat copied from \
         the one it was split off from is only in that one"
    )
}
