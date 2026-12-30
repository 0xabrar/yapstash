//! Reverts point to immutable prefixes. A rollback instead removes turns already read.
use super::*;
use anyhow::{ensure, Context};
use std::collections::{BTreeSet, HashSet};

#[derive(Default)]
pub(super) struct Replay {
    turns: Vec<u64>,
    started: Option<u64>,
    removed: BTreeMap<u64, u64>,
    skip: BTreeMap<u64, u64>,
    invalid: bool,
    header: Option<Value>,
    records: u64,
    retry: Retry,
    ordinal_offset: u64,
    pub own_header: bool,
}

// Codex can give a retried record a new timestamp.
fn after_timestamp(raw: &[u8]) -> Option<&[u8]> {
    let rest = raw.strip_prefix(br#"{"timestamp":""#)?;
    let end = rest.iter().position(|&b| b == b'"')?;
    chrono::DateTime::parse_from_rfc3339(std::str::from_utf8(&rest[..end]).ok()?).ok()?;
    Some(&rest[end..])
}

#[derive(Default)]
struct Retry {
    exact: Vec<u8>,
    body: Vec<u8>,
}

impl Retry {
    fn pending(&self) -> bool {
        !self.exact.is_empty() || !self.body.is_empty()
    }

    fn push(&mut self, part: &[u8]) -> Result<()> {
        let (longest, prefix) = match after_timestamp(part) {
            Some(body) => (&mut self.body, body),
            None => (&mut self.exact, part),
        };
        if prefix.len() > longest.len() {
            ensure!(prefix.starts_with(longest), "conflicting Codex retries");
            *longest = prefix.to_vec();
        } else {
            ensure!(longest.starts_with(prefix), "conflicting Codex retries");
        }
        Ok(())
    }
}

impl Replay {
    pub fn replaying(&self) -> bool {
        self.header.is_some() || self.records != 0
    }

    pub fn boundary(&self, standalone: Option<u64>) -> Option<u64> {
        if self.retry.pending() {
            return None;
        }
        if self.replaying() {
            return self.records.checked_add(self.ordinal_offset);
        }
        standalone
    }

    pub fn check_line(&mut self, raw: &[u8], loss: Option<logs::Loss<'_>>) -> Result<()> {
        let complete = match loss {
            Some(logs::Loss::Damaged) => anyhow::bail!("damaged Codex history"),
            Some(logs::Loss::CutOff(part)) => {
                // A complete record glued to a fragment already occupies its own ordinal.
                if part.len() == raw.len() {
                    self.retry.push(part)?;
                }
                &raw[part.len()..]
            }
            None => {
                ensure!(!raw.is_empty(), "empty Codex history line");
                raw
            }
        };
        if !complete.is_empty() && self.retry.pending() {
            ensure!(
                complete.starts_with(&self.retry.exact)
                    && (self.retry.body.is_empty()
                        || after_timestamp(complete)
                            .is_some_and(|body| body.starts_with(&self.retry.body))),
                "unmatched Codex retry"
            );
            self.retry = Retry::default();
        }
        Ok(())
    }

    pub fn visible(&mut self, record: &Value, line: u64) -> bool {
        self.own_header = self.header.is_some();
        if let Some(header) = self.header.take() {
            self.invalid |= header != *record;
        }
        if self.own_header || self.records != 0 {
            self.records += 1;
            self.invalid |= record["ordinal"]
                .as_u64()
                .is_none_or(|n| n.checked_sub(self.ordinal_offset) != Some(self.records - 1));
        }
        let data = &record["payload"];
        match (record["type"].as_str(), data["type"].as_str()) {
            (Some("event_msg"), Some("task_started" | "turn_started")) => {
                self.started = Some(line);
            }
            (Some("response_item"), Some("message")) if data["role"] == "user" => {
                let body = record::blocks(&data["content"]).unwrap_or_default();
                if !record::boilerplate(&body) && record::classify("user", body).0 == "human" {
                    self.turns.push(self.started.take().unwrap_or(line));
                }
            }
            (Some("event_msg"), Some("thread_rolled_back")) => {
                self.started = None;
                match data["num_turns"].as_u64() {
                    Some(0) => (),
                    Some(n) if n <= self.turns.len() as u64 => {
                        let index = self.turns.len() - n as usize;
                        let start = self.turns[index];
                        self.turns.truncate(index);
                        self.removed.split_off(&start);
                        self.removed.insert(start, line);
                    }
                    _ => self.invalid = true,
                }
            }
            _ => (),
        }
        !self
            .skip
            .range(..=line)
            .next_back()
            .is_some_and(|(_, end)| line <= *end)
    }
}

#[derive(Deserialize)]
struct Base {
    thread_id: String,
    end_ordinal_exclusive: u64,
    end_byte_offset: u64,
}

struct Part {
    archived_bases: Vec<String>,
    path: PathBuf,
    end: Option<Base>,
    header: Value,
    ordinal_offset: u64,
}

fn parts(
    folder: &Path,
    source: &SourceId,
    path: &Path,
    parent_saved: &ParentCheck<'_>,
) -> Result<Vec<Part>> {
    let files = logs(folder, &mut vec![])?;
    let mut seen = HashSet::new();
    let mut rollout = source.id.clone();
    let mut expected: Option<String> = None;
    let mut path = path.to_owned();
    let mut end = None;
    let mut parts = vec![];
    loop {
        ensure!(seen.insert(rollout.clone()), "cyclic Codex history");
        let stem = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(logs::stem)
            .context("invalid Codex rollout path")?;
        let name = stem.strip_suffix(&rollout).context("wrong Codex rollout")?;
        ensure!(name.ends_with(['-', '_']), "invalid Codex rollout name");
        let thread = match name.strip_suffix('_') {
            Some(root) => root
                .get(root.len().saturating_sub(36)..)
                .context("invalid revision")?,
            None => &rollout,
        };
        let first = logs::first_line(&path).context("missing Codex history header")?;
        let header: Value = serde_json::from_slice(&first)?;
        let meta = &header["payload"];
        ensure!(
            header["type"] == "session_meta"
                && meta["id"] == thread
                && expected.as_deref().is_none_or(|id| id == thread),
            "unrelated Codex history base"
        );
        let base = &meta["history_base"];
        let parent = if base.is_null() {
            None
        } else {
            let base: Base = serde_json::from_value(base.clone())?;
            ensure!(
                base.end_byte_offset > 0 && header["ordinal"] == base.end_ordinal_exclusive,
                "invalid Codex history boundary"
            );
            expected = Some(if name.ends_with('_') {
                thread.to_owned()
            } else {
                if !meta["forked_from_ordinal_exclusive"].is_null() {
                    ensure!(
                        meta["forked_from_ordinal_exclusive"] == base.end_ordinal_exclusive,
                        "inconsistent Codex fork boundary"
                    );
                }
                meta["forked_from_id"]
                    .as_str()
                    .context("missing Codex fork identity")?
                    .to_owned()
            });
            Some(base)
        };
        parts.push(Part {
            archived_bases: vec![],
            path,
            end,
            header,
            ordinal_offset: 0,
        });
        let Some(base) = parent else { break };
        rollout = base.thread_id.clone();
        let Some(next) = files.get(&rollout) else {
            ensure!(
                parts.len() == 1
                    && parts[0].header["payload"]["id"] == source.id
                    && expected.as_ref() == Some(&rollout)
                    && rollout != source.id,
                "missing Codex history base"
            );
            parts[0].archived_bases = parent_saved(
                &SourceId::new(App::Codex, &rollout),
                base.end_ordinal_exclusive,
                base.end_byte_offset,
            )?
            .context("missing Codex history base")?;
            parts[0].ordinal_offset = base.end_ordinal_exclusive;
            break;
        };
        path = next.clone();
        end = Some(base);
    }
    parts.reverse();
    Ok(parts)
}

fn replay(source: &SourceId, parts: &[Part], mut chat: Chat) -> Result<logs::News<Chat>> {
    let mut lines = 0;
    let mut entries = vec![];
    let mut places = vec![];
    let mut active = vec![];
    let mut unknown = BTreeSet::new();
    let mut bases = parts[0].archived_bases.clone();
    for part in parts {
        chat.replay.ordinal_offset = part.ordinal_offset;
        chat.replay.header = Some(part.header.clone());
        let mut news = logs::read_part(
            source,
            &part.path,
            chat,
            lines,
            part.end.as_ref().map(|b| b.end_byte_offset),
        )?;
        ensure!(
            news.lines() > lines
                && !news.state().replay.retry.pending()
                && !news.state().replay.invalid,
            "invalid Codex history ordinals"
        );
        lines = news.lines();
        entries.append(&mut news.entries);
        places.append(&mut news.places);
        active.append(&mut news.active);
        unknown.append(&mut news.unknown);
        if let Some(base) = &part.end {
            bases.push(news.digest().to_owned());
            ensure!(
                base.end_ordinal_exclusive == news.state().replay.records,
                "Codex history boundaries disagree"
            );
            chat = std::mem::take(news.state());
            chat.used = Used::default();
            chat.counted = false;
        } else {
            news.set_bases(bases);
            news.entries = entries;
            news.places = places;
            news.active = active;
            news.unknown = unknown;
            return Ok(news);
        }
    }
    anyhow::bail!("missing Codex history")
}

pub(super) fn read(
    folder: &Path,
    source: &SourceId,
    path: &Path,
    from: Option<&str>,
    parent_saved: &ParentCheck<'_>,
) -> Result<logs::News<Chat>> {
    let mut news = logs::read::<Chat>(source, path, from)?;
    let parts = if news.state().has_base {
        let parts = parts(folder, source, path, parent_saved)?;
        news = replay(source, &parts, Chat::default())?;
        parts
    } else {
        let state = news.state();
        let reread = state.replay.invalid || !state.replay.removed.is_empty();
        if !news.whole && reread {
            news = logs::read(source, path, None)?;
        }
        vec![]
    };
    ensure!(!news.state().replay.invalid, "invalid Codex rollback");
    if !news.state().replay.removed.is_empty() {
        let original = std::mem::take(&mut news.entries);
        let before = news.digest().to_owned();
        let mut chat = Chat::default();
        chat.replay.skip = std::mem::take(&mut news.state().replay.removed);
        news = if parts.is_empty() {
            logs::read_part(source, path, chat, 0, None)?
        } else {
            replay(source, &parts, chat)?
        };
        let replay = &news.state().replay;
        ensure!(
            !replay.invalid && replay.removed == replay.skip,
            "Codex rollback changed during read"
        );
        ensure!(before == news.digest(), "Codex log changed during rollback");
        let visible: HashSet<_> = news.entries.iter().map(|e| &e.reference).collect();
        news.superseded = original
            .into_iter()
            .filter(|e| !visible.contains(&e.reference))
            .collect();
    }
    Ok(news)
}
