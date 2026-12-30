//! A complete module for a made-up kind of log, to copy from and to test with. [`crate::open`]
//! never uses it.
//!
//! One `.jsonl` file per chat, only ever added to at the end. Every line is a record with
//! any of these fields: `time`, `who`, `text`, `title`, `output` (tokens) and `started_by`.

use crate::{About, Found, Originals, Reading};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};
use store::{App, ChatKind, Entry, EntryKind, SourceId, Tokens};

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Default)]
struct Position {
    version: u32,
    byte: usize,
    lines: usize,
    check: String,
    title: Option<String>,
    started_by: Option<String>,
    output: i64,
}

#[derive(Deserialize)]
struct Record {
    #[serde(default)]
    time: i64,
    who: Option<String>,
    #[serde(default)]
    text: String,
    title: Option<String>,
    started_by: Option<String>,
    #[serde(default)]
    output: i64,
}

pub struct Example {
    folder: PathBuf,
}
impl Example {
    pub fn new(folder: &Path) -> Self {
        Self {
            folder: folder.into(),
        }
    }
}

impl Originals for Example {
    fn store(&self) -> App {
        App::Claude
    }

    fn list(&self) -> Result<Vec<Found>> {
        let mut found = vec![];
        for file in fs::read_dir(&self.folder)? {
            let path = file?.path();
            if path.extension().is_some_and(|x| x == "jsonl") {
                let name = path.file_stem().context("no name")?.to_string_lossy();
                found.push(Found {
                    id: SourceId::new(self.store(), name),
                    location: path.to_str().context("unreadable path")?.into(),
                });
            }
        }
        found.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(found)
    }

    fn is_gone(&self, original: &Found) -> Result<bool> {
        Ok(!Path::new(&original.location).try_exists()?)
    }

    fn read(&self, original: &Found, read_up_to: Option<&str>) -> Result<Reading> {
        let log = fs::read(&original.location)?;
        let saved = read_up_to
            .and_then(|s| serde_json::from_str::<Position>(s).ok())
            .filter(|p| p.version == VERSION && check(&log, p.byte).as_ref() == Some(&p.check));
        let whole = saved.is_none();
        let mut at = saved.unwrap_or_default();
        at.version = VERSION;

        let mut entries = vec![];
        for line in log[at.byte..].split_inclusive(|b| *b == b'\n') {
            if !line.ends_with(b"\n") {
                break;
            }
            at.byte += line.len();
            at.lines += 1;
            let r: Record = serde_json::from_slice(line)
                .with_context(|| format!("{} line {}", original.location, at.lines))?;
            at.title = r.title.or(at.title);
            at.started_by = r.started_by.or(at.started_by);
            at.output += r.output;
            if let Some(who) = r.who {
                entries.push(Entry {
                    reference: format!("{}.L{}", original.id, at.lines),
                    time: r.time,
                    who: who.parse()?,
                    to: None,
                    kind: EntryKind::Message,
                    text: r.text,
                    queued: false,
                    copied_from: None,
                    native_id: None,
                    same_as: vec![],
                });
            }
        }
        at.check = check(&log, at.byte).context("the log shrank")?;

        Ok(Reading {
            superseded: vec![],
            unknown: Default::default(),
            places: vec![],
            split_from: None,
            entries,
            whole,
            lines: Some(at.lines as u64),
            read_up_to: serde_json::to_string(&at)?,
            active: Default::default(),
            ran: vec![],
            about: About {
                git: Default::default(),
                kind: match at.started_by {
                    Some(_) => ChatKind::Subagent,
                    None => ChatKind::Main,
                },
                title: at.title,
                project: None,
                provider: None,
                model: None,
                started_by: at.started_by.map(|id| SourceId::new(self.store(), id)),
                same_chat: vec![],
                finished: None,
                tokens: Tokens {
                    output: at.output,
                    ..Tokens::default()
                },
            },
        })
    }
}

fn check(log: &[u8], end: usize) -> Option<String> {
    let before = log.get(..end)?;
    let tail = &before[end.saturating_sub(4096)..];
    Some(format!("{:x}", Sha256::digest(tail)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn reads_what_is_new_and_starts_over_after_a_rewrite() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("aaaa.jsonl");
        fs::write(
            &path,
            r#"{"title":"Maps","output":5}
{"time":1000,"who":"human","text":"Where?","output":2}
{"time":2000,"who":"agent","te"#,
        )?;
        let store = Example::new(dir.path());
        let [log] = &store.list()?[..] else {
            panic!("one log expected")
        };
        let first = store.read(log, None)?;
        assert!(first.whole);
        assert_eq!(first.entries.len(), 1);
        assert_eq!(first.entries[0].reference, "claude:aaaa.L2");

        let mut file = fs::File::options().append(true).open(&path)?;
        writeln!(file, r#"xt":"There","output":4}}"#)?;
        let second = store.read(log, Some(&first.read_up_to))?;
        assert!(!second.whole);
        assert_eq!(second.entries.len(), 1);
        assert_eq!(second.entries[0].reference, "claude:aaaa.L3");
        assert_eq!(second.about.title.as_deref(), Some("Maps"));
        assert_eq!(second.about.tokens.output, 11);

        let third = store.read(log, Some(&second.read_up_to))?;
        assert!(!third.whole && third.entries.is_empty());
        assert_eq!(third.read_up_to, second.read_up_to);
        assert_eq!(third.about, second.about);

        let older = second
            .read_up_to
            .replace(r#""version":1"#, r#""version":0"#);
        assert!(store.read(log, Some(&older))?.whole);
        fs::write(&path, fs::read_to_string(&path)?.replace("Where", "Whose"))?;
        let fourth = store.read(log, Some(&second.read_up_to))?;
        assert!(fourth.whole);
        assert_eq!(fourth.entries.len(), 2);
        Ok(())
    }
}
