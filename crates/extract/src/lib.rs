//! Reads the originals of chats, and turns them into the entries the store keeps.
//!
//! There is one module for each place chats are kept, and all of them are used through
//! [`Originals`]. Nothing here changes an original.
//!
//! [`example`] is the smallest complete module. Start from it.

mod claude;
mod claude_records;
mod claude_repeat;
mod codex;
pub mod database;
pub mod example;
mod link;
mod logs;
mod opencode;
pub mod record;
mod t3;
mod tools;
mod unique;
mod unknown;

pub use claude::claude_project_matches;
pub use claude_repeat::verified_claude_repeat;
pub use codex::{codex_header, codex_revision, current_rollouts, guardian_reviews};
pub use logs::{CUT_OFF, DAMAGED};
pub use t3::{t3_finished, T3_ATTEMPTS};

use anyhow::Result;
use std::{collections::BTreeSet, path::Path};
use store::{Activity, App, ChatKind, Entry, Finished, Reader, SourceId, Tokens};

/// The verified chain of digests up to a missing Codex parent, including its own.
pub type ParentCheck<'a> = dyn Fn(&SourceId, u64, u64) -> Result<Option<Vec<String>>> + 'a;

/// One place that keeps chats, such as Claude's log folder or T3's database.
pub trait Originals {
    fn store(&self) -> App;

    /// Everything there is now. Called on every run, so it must not read any text, apart from the
    /// first line of a log if that says whether it is a chat at all.
    fn list(&self) -> Result<Vec<Found>>;

    /// The preferred originals and any additional files with those same IDs.
    fn list_with_copies(&self) -> Result<(Vec<Found>, Vec<Found>)> {
        Ok((self.list()?, vec![]))
    }

    /// What an original gained since `read_up_to`, which is a value an earlier call returned
    /// for the same original, or None to read all of it.
    ///
    /// A position that no longer fits, because the original was rewritten or the position
    /// came from older code, means reading from the start and saying so in
    /// [`Reading::whole`]. A message that is still being written is left for next time.
    fn read(&self, original: &Found, read_up_to: Option<&str>) -> Result<Reading>;

    fn log_metadata(&self, original: &Found) -> Result<LogMetadata> {
        anyhow::bail!("{} is not a provider log", original.id)
    }

    /// A direct fork can keep its local records if the check confirms the missing
    /// parent at the fork boundary. Saving and cleanup use the same archive check.
    fn read_with_parent_check(
        &self,
        original: &Found,
        read_up_to: Option<&str>,
        _parent_saved: &ParentCheck<'_>,
    ) -> Result<Reading> {
        self.read(original, read_up_to)
    }

    /// Whether an original that `list` doesn't find any more was really taken away. When its
    /// whole folder is missing, or may be hidden, that is not known, and the answer is no.
    fn is_gone(&self, original: &Found) -> Result<bool>;

    /// A deletion record may revoke a saved finish or move it later.
    fn finish_after_removal(&self, _id: &str, saved: Finished) -> Result<Option<Finished>> {
        Ok(Some(saved))
    }
}

impl dyn Originals + '_ {
    pub fn read_for_check(&self, original: &Found, cursor: Option<&str>) -> Result<Reading> {
        self.read(original, cursor)?.redacted()
    }

    pub fn read_for_archive(
        &self,
        original: &Found,
        read_up_to: Option<&str>,
        db: &Reader,
    ) -> Result<Reading> {
        let read_up_to =
            read_up_to.filter(|_| !matches!(original.id.store, App::Claude | App::Codex));
        let mut reading =
            self.read_with_parent_check(original, read_up_to, &|parent, ordinal, bytes| {
                let Some(saved) = db.source(parent)? else {
                    return Ok(None);
                };
                let checkpoint: serde_json::Value = serde_json::from_str(&saved.read_up_to)?;
                if saved.checked_at.is_none()
                    || saved.gone_at.is_none()
                    || !codex::matches_boundary(&checkpoint, ordinal, bytes)
                {
                    return Ok(None);
                }
                let mut at: logs::Checkpoint = serde_json::from_value(checkpoint)?;
                at.bases.push(at.check);
                Ok(Some(at.bases))
            })?;
        if reading.lines.is_some() {
            reading.read_up_to = logs::archive_checkpoint(&reading.read_up_to)?;
        }
        reading.redacted()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Stays the same when a log moves or is compressed.
    pub id: SourceId,
    /// The log's path. For a database, the thread or session ID.
    pub location: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    /// In the order they happened. References start with the original's ID, then a dot.
    pub entries: Vec<Entry>,
    /// Whether `entries` is the whole original instead of only what is new.
    pub whole: bool,
    /// Entries hidden by a recorded branch or rollback, used only to check prior saves.
    pub superseded: Vec<Entry>,
    /// What else happened, such as tool calls. It is not saved, but it counts for the dates of
    /// the chat, and shows that somebody still uses it.
    pub active: Activity,
    /// The calls of a provider that a T3 thread has too, when the call itself isn't saved. Each is
    /// the session and the provider's own ID of the call.
    pub ran: Vec<(SourceId, String)>,
    /// The app's own ID of every line of a log that something happened in. Complete only when `whole`
    /// is set, and empty for a database.
    pub places: Vec<Place>,
    /// The log this one was split off from. A copied line that isn't there can be in the one
    /// that was split off from in turn. Only sure when `whole` is set.
    pub split_from: Option<SourceId>,
    /// How many lines a log has now. None for a database.
    pub lines: Option<u64>,
    /// The kinds of records in this part of the log that hold words this module can't read, such
    /// as after the app changed its format. An original with any of them must not be deleted.
    pub unknown: BTreeSet<String>,
    /// Where the next call should continue. The text is this module's own business. It has to
    /// hold everything needed to continue, such as running token totals and a version that
    /// changes whenever the module would read old records differently.
    pub read_up_to: String,
    pub about: About,
}

/// Where a log has the message that the app knows by this ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub id: String,
    /// The references of its entries start with this: `claude:ID.L42`.
    pub line: String,
    /// The log this line was copied from, and the ID of the line there.
    pub copy_of: Option<(SourceId, String)>,
}

/// What an original says about its chat. Always complete and up to date, even when nothing is
/// new, because it replaces what was saved before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct About {
    pub git: store::Git,
    pub kind: ChatKind,
    pub title: Option<String>,
    pub project: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub started_by: Option<SourceId>,
    /// Originals that hold the same chat, such as the log behind a T3 thread.
    pub same_chat: Vec<SourceId>,
    pub finished: Option<Finished>,
    pub tokens: Tokens,
}

pub struct LogMetadata {
    pub kind: ChatKind,
    pub started_by: Option<SourceId>,
    pub project: Option<String>,
    pub split_from: Option<SourceId>,
}

impl From<LogMetadata> for Reading {
    fn from(log: LogMetadata) -> Self {
        Self {
            about: About {
                kind: log.kind,
                started_by: log.started_by,
                project: log.project,
                git: Default::default(),
                tokens: Default::default(),
                same_chat: vec![],
                title: None,
                provider: None,
                model: None,
                finished: None,
            },
            whole: false,
            entries: vec![],
            superseded: vec![],
            active: Default::default(),
            ran: vec![],
            places: vec![],
            split_from: log.split_from,
            lines: None,
            unknown: Default::default(),
            read_up_to: String::new(),
        }
    }
}

/// Force a full reread while preserving the evidence needed to check it.
pub fn invalidate_cursor(cursor: &str) -> String {
    let Some(start) = cursor.find('{') else {
        return String::new();
    };
    let (prefix, position) = cursor.split_at(start);
    let Ok(serde_json::Value::Object(mut fields)) = serde_json::from_str(position) else {
        return String::new();
    };
    fields.insert("version".into(), 0.into());
    format!("{prefix}{}", serde_json::Value::Object(fields))
}

pub fn open(home: &Path) -> Result<Vec<Box<dyn Originals>>> {
    let all = [
        claude::open(home)?,
        codex::open(home)?,
        t3::open(home)?,
        opencode::open(home)?,
    ];
    Ok(all.into_iter().flatten().collect())
}

impl Reading {
    pub fn extends_log(&self, found: &Found, saved: &str) -> Result<bool> {
        logs::verified_extension(Path::new(&found.location), saved, &self.read_up_to)
    }

    pub fn covers_copy(&self, found: &Found, other: &Self) -> Result<bool> {
        Ok(self.entries.starts_with(&other.entries)
            || (!self.superseded.is_empty()
                && logs::verified_extension(
                    Path::new(&found.location),
                    &other.read_up_to,
                    &self.read_up_to,
                )?))
    }

    pub fn at_checkpoint(&self, cursor: &str) -> bool {
        if self.read_up_to == cursor {
            return true;
        }
        if self.lines.is_some() {
            return logs::same_position_ignoring_version(&self.read_up_to, cursor);
        }
        match (self.read_up_to.split_once(':'), cursor.split_once(':')) {
            (Some((a, rows)), Some((b, saved))) if a == b && a.len() == 64 => {
                logs::same_position_ignoring_version(rows, saved)
            }
            _ => false,
        }
    }

    pub fn same_history(mut self, before: &Self) -> bool {
        if !self.at_checkpoint(&before.read_up_to) {
            return false;
        }
        self.read_up_to.clone_from(&before.read_up_to);
        self == *before
    }

    fn redacted(mut self) -> Result<Self> {
        use store::redact;
        for entry in self.entries.iter_mut().chain(&mut self.superseded) {
            redact::entry(entry)?;
        }
        let about = &mut self.about;
        for value in [
            &mut about.git.branch,
            &mut about.title,
            &mut about.project,
            &mut about.provider,
            &mut about.model,
        ]
        .into_iter()
        .flatten()
        {
            redact::text(value)?;
        }
        redact::checkpoint(&mut self.read_up_to)?;
        Ok(self)
    }
}
