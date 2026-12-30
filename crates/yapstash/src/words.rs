use crate::{
    about,
    args::Search as Args,
    collect::{fits, Skipped},
    coverage,
    cursor::{self, ChatsPassed},
    digest, extend,
    history::{scan_without_copies, Chat, History},
    iso,
    parallel::parallel,
    render,
    search::{find_damaged, select},
    Filter, Row,
};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::{cmp::Reverse, collections::BTreeSet, path::Path};
use store::{Matches, Reader, Who, Words};

const LIMIT: usize = 10;

pub fn search(db: &Path, a: &Args, f: Filter) -> Result<Value> {
    ensure!(!a.terms.is_empty(), "--words needs words to look for");
    ensure!(
        f.who != Some(Who::Injected),
        "--words leaves out what programs put into a chat. Search for exact text instead"
    );
    let words = Words::split(&a.terms.join(" "))?;
    ensure!(!words.is_empty(), "--words found no word in the terms");
    let history = History::open(db)?;
    let matches = history.db.find(&words)?;
    let chats = select(&history, a, &f, Some(matches.chats()))?;
    let state = chats.iter().map(|c| format!("{} {}\n", c.key(), c.last_at));
    let state = digest(&format!(
        "{:?}\n{}",
        history.db.saved_at()?,
        state.collect::<String>()
    ));
    let tag = cursor::page_tag(a);
    let skip = match &a.cursor {
        Some(token) => ChatsPassed::decode(&tag, token, &state)?.0,
        None => 0,
    };
    let titles = f.who.is_none() && a.types.is_empty() && a.since.is_none() && a.until.is_none();
    let look = Look {
        filter: &f,
        matches: &matches,
        titles,
    };

    let mut left: BTreeSet<(Reverse<usize>, usize)> = (chats.iter().enumerate())
        .filter_map(|(i, c)| Some((Reverse(matches.most(c.id, usize::MAX)?), i)))
        .collect();
    let limit = a.limit.unwrap_or(LIMIT);
    let (mut rows, mut bytes, mut passed, mut more) = (vec![], 0, 0, false);
    let mut shown_chats = vec![];
    let mut skipped = Skipped::default();
    let mut step = history.budget.threads;
    'page: while let Some(&(Reverse(count), _)) = left.first() {
        let same = left.iter().take_while(|(Reverse(n), _)| *n == count);
        let batch: Vec<usize> = same.take(step).map(|(_, i)| *i).collect();
        let found = parallel(
            &history.budget,
            batch.len(),
            |_| 0,
            || Reader::open(db),
            |db, i| look.latest_message_or_title(db, &chats[batch[i]], count),
        )?;
        for (i, row) in batch.into_iter().zip(found) {
            left.remove(&(Reverse(count), i));
            let chat = &chats[i];
            let row = match row {
                Ok(row) => row,
                Err(e) => {
                    skipped.add(chat, e)?;
                    continue;
                }
            };
            let Some(mut row) = row else {
                let fewer = matches.most(chat.id, count);
                left.extend(fewer.map(|n| (Reverse(n), i)));
                continue;
            };
            if passed < skip {
                passed += 1;
                continue;
            }
            if rows.is_empty() && skip > 0 {
                // The page before this one ended here, so it named these.
                skipped = Skipped::default();
            }
            if rows.len() == limit {
                more = true;
                break 'page;
            }
            if !a.full {
                row.excerpt_around = Words::place(&row.text, &matches.rarest)?.unwrap_or(0);
            }
            let mut shown = render(chat, &row, a.full, &f)?;
            let size = shown["text"].as_str().map_or(0, str::len);
            if !fits(rows.len(), bytes, size) {
                more = true;
                break 'page;
            }
            bytes += size;
            shown_chats.push(chat);
            extend(&mut shown, about(chat));
            shown["chat"] = json!(chat.key());
            shown["last_time"] = json!(iso(chat.last_at)?);
            shown["words"] = json!(count);
            rows.push(shown);
        }
        step = step.saturating_mul(2).min(64);
    }
    let next = more.then(|| ChatsPassed(skip + rows.len()).encode(&tag, &state));
    let mut damaged = BTreeSet::new();
    let found = history.db.damaged()?;
    for chat in shown_chats {
        if let Err(e) = find_damaged(&history.db, chat, Some(&found), &mut damaged) {
            skipped.add(chat, e)?;
        }
    }
    let mut out = coverage(&history.db)?;
    out["scope"] = json!("words");
    out["words"] = json!(words);
    out["complete"] = json!(next.is_none());
    out["next_cursor"] = json!(next);
    out["returned"] = json!(rows.len());
    if !damaged.is_empty() {
        out["unreadable_records"] = json!(damaged);
    }
    if matches.unread_blocks > 0 {
        out["missing_parts"] = json!(matches.unread_blocks);
    }
    skipped.describe(&mut out);
    out["results"] = Value::Array(rows);
    Ok(out)
}

struct Look<'a> {
    filter: &'a Filter,
    matches: &'a Matches,
    titles: bool,
}
impl Look<'_> {
    fn latest_message_or_title(
        &self,
        db: &Reader,
        chat: &Chat,
        count: usize,
    ) -> Result<Option<Row>> {
        if !chat.visible_in(db)? {
            return Ok(None);
        }
        let f = self.filter;
        let mut last = None;
        let found = self.matches.with(chat.id, count);
        scan_without_copies(db, chat, &f.saved(), Some(&found), |entry| {
            if f.hears(&entry) {
                last = Some(Row::said(entry));
            }
            Ok(true)
        })?;
        let title =
            || (self.titles && self.matches.title(chat.id) == count).then(|| Row::title(chat));
        Ok(last.or_else(title))
    }
}
