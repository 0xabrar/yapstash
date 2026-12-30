use crate::{record, unknown::Unknown, Found, Place};
use anyhow::{Context, Result};
use chrono::DateTime;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use store::{App, Entry, EntryKind, SourceId, Tokens, Who};

pub use store::{CUT_OFF, DAMAGED};
pub(super) const LONGEST_HALF: usize = 64 << 10;
const LONGEST_LINE: u64 = 128 << 20;

pub fn find(
    folder: &Path,
    id: &dyn Fn(&Path, &str) -> Option<String>,
    found: &mut BTreeMap<String, PathBuf>,
    copies: &mut Vec<(String, PathBuf)>,
) -> Result<()> {
    let files = match fs::read_dir(folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        files => files.with_context(|| format!("cannot read {}", folder.display()))?,
    };
    for file in files {
        let file = file?;
        let path = file.path();
        let kind = file.file_type()?;
        if kind.is_dir() {
            find(&path, id, found, copies)?;
            continue;
        }
        let name = file.file_name();
        let stem = name.to_str().and_then(stem).filter(|_| kind.is_file());
        let Some(id) = stem.and_then(|stem| id(&path, stem)) else {
            continue;
        };
        let rank = |p: &Path| (!compressed(p), p.metadata().map_or(0, |m| m.len()));
        if let Some(other) = found.get_mut(&id) {
            let mut extra = path;
            if rank(&extra) > rank(other) {
                std::mem::swap(other, &mut extra);
            }
            copies.push((id, extra));
        } else {
            found.insert(id, path);
        }
    }
    Ok(())
}

pub fn stem(name: &str) -> Option<&str> {
    name.strip_suffix(".zst")
        .unwrap_or(name)
        .strip_suffix(".jsonl")
}

const LARGEST_CODEX_WINDOW_LOG: u32 = 27;

pub(super) fn reader(path: &Path) -> Result<Box<dyn BufRead>> {
    let file = File::open(path)?;
    let text: Box<dyn BufRead> = match compressed(path) {
        true => {
            let mut text = zstd::stream::read::Decoder::new(file)?;
            text.window_log_max(LARGEST_CODEX_WINDOW_LOG)?;
            Box::new(BufReader::new(text))
        }
        false => Box::new(BufReader::new(file)),
    };
    Ok(text)
}

pub fn first_line(path: &Path) -> Result<Vec<u8>> {
    let mut text = reader(path)?;
    let mut line = vec![];
    let mut first = text.by_ref().take(LONGEST_LINE + 1);
    first.read_until(b'\n', &mut line)?;
    anyhow::ensure!(
        line.len() as u64 <= LONGEST_LINE,
        "Codex header exceeds the record limit"
    );
    Ok(line)
}

fn compressed(path: &Path) -> bool {
    path.extension() == Some(OsStr::new("zst"))
}

pub trait State: Default + Serialize + DeserializeOwned {
    const VERSION: u32;

    fn decode(raw: &[u8], _unknown: &mut Unknown) -> serde_json::Result<Value> {
        serde_json::from_slice(raw)
    }

    fn check_line(&mut self, _raw: &[u8], _loss: Option<Loss<'_>>) -> Result<()> {
        Ok(())
    }

    fn record(&mut self, record: &Value, line: &mut Line) -> Result<()>;
}

pub struct Line<'a> {
    pub source: &'a SourceId,
    time: i64,
    pub copied_from: Option<SourceId>,
    pub id: Option<String>,
    pub copy_of: Option<(SourceId, String)>,
    pub number: u64,
    pub unknown: &'a mut Unknown,
    entries: &'a mut Vec<Entry>,
    acted: bool,
}

impl Line<'_> {
    pub fn message(&mut self, who: Who, kind: EntryKind, text: String) -> Option<&mut Entry> {
        let key = self
            .id
            .as_deref()
            .and_then(|id| crate::link::identity(&self.source.to_string(), id, false, kind));
        let entry = self.add(String::new(), who, kind, text)?;
        entry.native_id = key;
        Some(entry)
    }

    pub fn part(
        &mut self,
        n: usize,
        call: &Value,
        who: Who,
        kind: EntryKind,
        text: String,
    ) -> Option<&mut Entry> {
        let key = call
            .as_str()
            .and_then(|id| crate::link::identity(&self.source.to_string(), id, true, kind));
        let entry = self.add(format!("T{n}"), who, kind, text)?;
        entry.native_id = key;
        Some(entry)
    }

    pub fn did_something_unsaved(&mut self) {
        self.acted = true;
    }

    fn add(&mut self, part: String, who: Who, kind: EntryKind, text: String) -> Option<&mut Entry> {
        if text.trim().is_empty() {
            return None;
        }
        let copied_from = self
            .copied_from
            .clone()
            .or_else(|| record::handed_over(&text));
        self.entries.push(Entry {
            reference: format!("{}.L{}{part}", self.source, self.number),
            time: self.time,
            who,
            to: None,
            kind,
            text,
            queued: false,
            copied_from,
            native_id: None,
            same_as: vec![],
        });
        self.entries.last_mut()
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Position<S> {
    version: u32,
    file: Stamp,
    byte: u64,
    lines: u64,
    open: bool,
    cacheable: bool,
    check: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    bases: Vec<String>,
    time: i64,
    state: S,
}

#[derive(Serialize, Deserialize, Default, PartialEq, Clone, Copy)]
struct Stamp {
    device: u64,
    inode: u64,
    ctime: (i64, i64),
    compressed: bool,
    changed: u64,
    size: u64,
}

#[derive(Clone, Copy)]
pub enum Loss<'a> {
    CutOff(&'a [u8]),
    Damaged,
}

/// After half a line, the app can have written the next record right behind it.
fn parse<'a, S: State>(line: &'a [u8], unknown: &mut Unknown) -> (Option<Value>, Option<Loss<'a>>) {
    fn half(part: &[u8]) -> Option<Loss<'_>> {
        let cut = serde_json::from_slice::<Value>(part).is_err_and(|e| e.is_eof());
        (cut && part.len() <= LONGEST_HALF).then_some(Loss::CutOff(part))
    }
    if line.is_empty() {
        return (None, None);
    }
    if let Ok(record) = S::decode(line, unknown) {
        return (Some(record), None);
    }
    if let Some(half) = half(line) {
        return (None, Some(half));
    }
    for at in memchr::memmem::find_iter(line, b"{\"") {
        if let Ok(record) = S::decode(&line[at..], unknown) {
            if let Some(half) = half(&line[..at]) {
                return (Some(record), Some(half));
            }
        }
    }
    (None, Some(Loss::Damaged))
}

pub struct News<S> {
    pub entries: Vec<Entry>,
    pub superseded: Vec<Entry>,
    pub whole: bool,
    pub active: Vec<(u64, i64)>,
    pub places: Vec<Place>,
    pub unknown: BTreeSet<String>,
    position: Position<S>,
}

impl<S: State> News<S> {
    pub fn digest(&self) -> &str {
        &self.position.check
    }
    pub fn set_bases(&mut self, bases: Vec<String>) {
        self.position.bases = bases;
    }
    pub fn state(&mut self) -> &mut S {
        &mut self.position.state
    }
    pub fn lines(&self) -> u64 {
        self.position.lines
    }
    pub fn read_up_to(&self) -> Result<String> {
        Ok(serde_json::to_string(&self.position)?)
    }
}

pub fn read<S: State>(source: &SourceId, path: &Path, read_up_to: Option<&str>) -> Result<News<S>> {
    let saved = read_up_to
        .and_then(|s| serde_json::from_str::<Position<S>>(s).ok())
        .filter(|p| p.version == S::VERSION);
    if let Some(saved) = saved {
        let (file, stamp) = open_log(path)?;
        if saved.cacheable && saved.file == stamp {
            return Ok(News {
                entries: vec![],
                superseded: vec![],
                whole: false,
                active: vec![],
                places: vec![],
                unknown: BTreeSet::new(),
                position: saved,
            });
        }
        if let Some(text) = Text::after(file, stamp, saved.byte, &saved.check)? {
            return text.read(source, saved, false);
        }
    }
    read_part(source, path, S::default(), 0, None)
}

pub fn read_part<S: State>(
    source: &SourceId,
    path: &Path,
    state: S,
    lines: u64,
    end: Option<u64>,
) -> Result<News<S>> {
    let start = Position {
        version: S::VERSION,
        lines,
        state,
        ..Position::default()
    };
    let (file, stamp) = open_log(path)?;
    let mut text = Text::new(file, stamp)?;
    if let Some(end) = end {
        text.input = Box::new(text.input.take(end));
    }
    let mut news = text.read(source, start, true)?;
    if let Some(end) = end {
        news.position.cacheable = false;
        anyhow::ensure!(
            news.position.byte == end && !news.position.open,
            "Codex history byte offset does not end at a complete line"
        );
    }
    Ok(news)
}

fn open_log(path: &Path) -> Result<(File, Stamp)> {
    let file = File::open(path)?;
    let about = file.metadata()?;
    let stamp = Stamp {
        device: about.dev(),
        inode: about.ino(),
        ctime: (about.ctime(), about.ctime_nsec()),
        compressed: compressed(path),
        changed: about.modified()?.duration_since(UNIX_EPOCH)?.as_nanos() as u64,
        size: about.len(),
    };
    Ok((file, stamp))
}

#[derive(Serialize, Deserialize)]
pub(super) struct Checkpoint {
    version: u32,
    byte: u64,
    lines: u64,
    #[serde(default)]
    open: bool,
    pub check: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bases: Vec<String>,
    #[serde(default)]
    state: Boundary,
}

#[derive(Default, Serialize, Deserialize)]
struct Boundary {
    next_ordinal: Option<u64>,
}

pub(super) fn archive_checkpoint(position: &str) -> Result<String> {
    let checkpoint: Checkpoint = serde_json::from_str(position)?;
    Ok(serde_json::to_string(&checkpoint)?)
}

pub(super) fn verified_extension(path: &Path, saved: &str, current: &str) -> Result<bool> {
    type Cursor = Checkpoint;
    let (Ok(before), Ok(now)) = (
        serde_json::from_str::<Cursor>(saved),
        serde_json::from_str::<Cursor>(current),
    ) else {
        return Ok(false);
    };
    if now.byte < before.byte || now.bases != before.bases {
        return Ok(false);
    }
    if now.byte == before.byte {
        return Ok(now.check == before.check);
    }
    let (file, stamp) = open_log(path)?;
    let Some(mut text) = Text::after(file, stamp, before.byte, &before.check)? else {
        return Ok(false);
    };
    let extra = now.byte - before.byte;
    let count = io::copy(&mut text.input.take(extra), &mut text.digest)?;
    Ok(count == extra && format!("{:x}", text.digest.finalize()) == now.check)
}

pub(super) fn matches_complete_log(cursor: &str, lines: u64, check: &str) -> bool {
    serde_json::from_str::<Checkpoint>(cursor)
        .is_ok_and(|at| !at.open && at.lines == lines && at.check == check)
}

pub(super) fn same_position_ignoring_version(a: &str, b: &str) -> bool {
    let position = |cursor: &str| {
        let mut fields = serde_json::from_str::<serde_json::Map<String, Value>>(cursor).ok()?;
        fields.remove("version")?.as_u64()?;
        if let Some(cacheable) = fields.remove("cacheable") {
            cacheable.as_bool()?;
        }
        Some(fields)
    };
    matches!((position(a), position(b)), (Some(a), Some(b)) if a == b)
}

struct Text {
    input: Box<dyn BufRead>,
    file: Stamp,
    digest: Sha256,
    timestamp_settled: bool,
}

impl Text {
    fn new(file: File, stamp: Stamp) -> Result<Self> {
        // Linux can stamp two same-size writes in one clock tick identically.
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
        let input: Box<dyn BufRead> = if stamp.compressed {
            let mut text = zstd::stream::read::Decoder::new(file)?;
            text.window_log_max(LARGEST_CODEX_WINDOW_LOG)?;
            Box::new(BufReader::with_capacity(1 << 16, text))
        } else {
            Box::new(BufReader::with_capacity(1 << 16, file))
        };
        Ok(Self {
            input,
            file: stamp,
            digest: Sha256::new(),
            timestamp_settled: stamp.ctime.0 < now - 1,
        })
    }

    fn after(file: File, stamp: Stamp, byte: u64, check: &str) -> Result<Option<Self>> {
        let mut text = Self::new(file, stamp)?;
        let mut prefix = text.input.by_ref().take(byte);
        let count = io::copy(&mut prefix, &mut text.digest)?;
        Ok(
            (count == byte && format!("{:x}", text.digest.clone().finalize()) == check)
                .then_some(text),
        )
    }

    fn read<S: State>(
        mut self,
        source: &SourceId,
        mut at: Position<S>,
        whole: bool,
    ) -> Result<News<S>> {
        let mut entries = vec![];
        let mut active = vec![];
        let mut places = vec![];
        let mut unknown = Unknown::default();
        if whole {
            at.time = (self.file.changed / 1_000_000) as i64;
        }
        if at.open && self.input.fill_buf()?.first() == Some(&b'\n') {
            self.input.consume(1);
            self.passed(&mut at, b"\n");
        }
        at.cacheable = false;
        let mut bytes = vec![];
        loop {
            bytes.clear();
            let mut next = self.input.by_ref().take(LONGEST_LINE);
            let length = next.read_until(b'\n', &mut bytes)? as u64;
            if length == 0 {
                at.cacheable = !at.open && self.timestamp_settled;
                break;
            }
            let ended = bytes.ends_with(b"\n");
            let too_long = !ended && length == LONGEST_LINE;
            let raw = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
            let raw = raw.strip_suffix(b"\r").unwrap_or(raw).trim_ascii_start();
            let (record, lost) = match too_long {
                true => (None, Some(Loss::Damaged)),
                false => parse::<S>(raw, &mut unknown),
            };
            if record.is_none() && !ended && !too_long {
                break;
            }
            at.state.check_line(raw, lost)?;
            self.passed(&mut at, &bytes);
            if too_long {
                self.skip_line(&mut at)?;
            }
            at.lines += 1;
            let time = record.as_ref().and_then(|r| r["timestamp"].as_str());
            if let Some(time) = time.and_then(|t| DateTime::parse_from_rfc3339(t).ok()) {
                at.time = time.timestamp_millis();
            }
            let before = entries.len();
            let mut line = Line {
                source,
                time: at.time,
                copied_from: None,
                id: None,
                copy_of: None,
                number: at.lines,
                unknown: &mut unknown,
                entries: &mut entries,
                acted: false,
            };
            if let Some(lost) = lost {
                let lost = match lost {
                    Loss::CutOff(part) => {
                        let part = if record.is_some() {
                            part
                        } else {
                            part.trim_ascii_end()
                        };
                        format!("{CUT_OFF}\n{}", String::from_utf8_lossy(part))
                    }
                    Loss::Damaged => DAMAGED.into(),
                };
                match record {
                    None => line.message(Who::Injected, EntryKind::Message, lost),
                    Some(_) => line.part(0, &Value::Null, Who::Injected, EntryKind::Message, lost),
                };
            }
            if let Some(record) = record {
                at.state.record(&record, &mut line)?;
            }
            let (id, copy_of, acted) = (line.id, line.copy_of, line.acted);
            if acted && line.copied_from.is_none() {
                active.push((at.lines, at.time));
            }
            if let Some(id) = id.filter(|_| acted || entries.len() > before) {
                places.push(Place {
                    id,
                    line: format!("{source}.L{}", at.lines),
                    copy_of,
                });
            }
        }
        at.file = self.file;
        at.check = format!("{:x}", self.digest.finalize());
        Ok(News {
            entries,
            superseded: vec![],
            whole,
            active,
            places,
            unknown: unknown.0,
            position: at,
        })
    }

    fn skip_line<S>(&mut self, at: &mut Position<S>) -> Result<()> {
        while at.open {
            let more = self.input.fill_buf()?;
            if more.is_empty() {
                break;
            }
            let end = memchr::memchr(b'\n', more).map_or(more.len(), |i| i + 1);
            let more = more[..end].to_vec();
            self.input.consume(end);
            self.passed(at, &more);
        }
        Ok(())
    }

    fn passed<S>(&mut self, at: &mut Position<S>, bytes: &[u8]) {
        at.byte += bytes.len() as u64;
        at.open = !bytes.ends_with(b"\n");
        self.digest.update(bytes);
    }
}

pub fn found(store: App, logs: impl IntoIterator<Item = (String, PathBuf)>) -> Vec<Found> {
    logs.into_iter()
        .map(|(id, path)| Found {
            id: SourceId::new(store, id),
            location: path.to_string_lossy().into_owned(),
        })
        .collect()
}

pub fn is_gone(folder: &Path, path: &Path) -> Result<bool> {
    let kind = |p: &Path| match fs::symlink_metadata(p) {
        Ok(about) => Ok(Some(about.file_type())),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(e).with_context(|| format!("cannot look at {}", p.display())),
    };
    if !path.starts_with(folder) || !kind(folder)?.is_some_and(|k| k.is_dir()) {
        return Ok(false);
    }
    for (n, above) in path.ancestors().enumerate() {
        if let Some(kind) = kind(above)? {
            return Ok(n > 0 && kind.is_dir());
        }
    }
    Ok(false)
}

#[derive(Serialize, Deserialize, Default)]
pub struct Used {
    total: [i64; 3],
    last: (String, [i64; 3]),
}

impl Used {
    /// Logs repeat what a request used, and it can have grown by then.
    pub fn add(&mut self, request: &str, used: [i64; 3]) {
        if self.last.0 != request {
            self.last = (request.to_owned(), [0; 3]);
        }
        for (i, used) in used.into_iter().enumerate() {
            self.total[i] += used - self.last.1[i];
            self.last.1[i] = used;
        }
    }

    pub fn tokens(&self) -> Tokens {
        let [cached_in, uncached_in, output] = self.total;
        Tokens {
            cached_in,
            uncached_in,
            output,
        }
    }
}
