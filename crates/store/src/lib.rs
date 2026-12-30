#![cfg_attr(not(feature = "write"), allow(dead_code))]

mod body;
mod codec;
mod filter;
mod git;
#[cfg(feature = "write")]
mod index;
mod names;
mod reader;
pub mod redact;
mod words;
#[cfg(feature = "write")]
mod writer;

pub use filter::{Filter, Pattern};
pub use git::{Git, PullRequest};
pub use names::{App, ChatKind, EntryKind, FinishedHow, Who};
pub use reader::{Listing, Reader};
pub use words::{Found, Matches, Words};
#[cfg(feature = "write")]
pub use writer::{Original, Save, Text, Writer};

#[cfg(not(target_os = "linux"))]
compile_error!("only Linux is supported: finding running programs and open files needs /proc");

use anyhow::{bail, Context, Result};
use std::{env, fmt, path::PathBuf, str::FromStr};

/// The home folder with the chats and the database with their saved copy. Without either it is
/// this person's own. A home folder that is named is a copy, and a copy has a database of its
/// own, so one is never given without the other.
pub fn places(home: Option<PathBuf>, db: Option<PathBuf>) -> Result<(PathBuf, PathBuf)> {
    match (home, db) {
        (Some(home), Some(db)) => Ok((home, db)),
        (None, None) => {
            let home = own_home()?;
            let db = home.join(".local/share/chats/chats.db");
            Ok((home, db))
        }
        _ => bail!("give both --home DIR and --db FILE, or neither"),
    }
}

pub fn own_home() -> Result<PathBuf> {
    let home = env::var_os("HOME").filter(|home| !home.is_empty());
    Ok(home
        .context("there is no HOME to look for chats in")?
        .into())
}

const SCHEMA: i64 = 7;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Entry {
    /// Source-scoped identity when the original provides one.
    pub native_id: Option<String>,
    /// Where it came from: the original's [`SourceId`], a dot, and a position inside that
    /// original. `claude:ID.L42`. Rewrites can reuse a position.
    pub reference: String,
    /// Milliseconds since 1970, UTC.
    pub time: i64,
    pub who: Who,
    /// Who it was for, when an agent wrote to an agent.
    pub to: Option<String>,
    pub kind: EntryKind,
    pub text: String,
    /// Typed while the agent was still working, so it waited for its turn.
    pub queued: bool,
    /// Set when a chat that was split off from another one starts with a copy of it: the
    /// original this was copied from. While that one is saved too, this is the same entry again.
    pub copied_from: Option<SourceId>,
    /// References of the same message in other originals of this chat. It is saved
    /// once, and these are the copies that were left out.
    pub same_as: Vec<String>,
}

/// Saved in the place of a line that could not be read.
pub const DAMAGED: &str = "[A line of this log is damaged and could not be read.]";
/// Saved before the half of a line that was cut off, such as when the disk was full. The rest of it
/// never existed, so the log has nothing that isn't saved.
pub const CUT_OFF: &str =
    "[A line of this log was cut off while it was written. This is all of it:]";

impl Entry {
    /// Whether it stands for a damaged record of the original.
    pub fn is_damaged(&self) -> bool {
        self.who == Who::Injected && (self.text == DAMAGED || self.text.starts_with(CUT_OFF))
    }
    /// Whether a program put it into the chat to tell about an agent that the chat started.
    pub fn names_agent(&self) -> bool {
        let starts = ["Delegated task ", "The thread you launched, ["];
        self.who == Who::Injected && starts.iter().any(|s| self.text.starts_with(s))
    }
}

/// The first and last time that something happened which is not saved, such as a tool call. It
/// counts for the dates of a chat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity(Option<(i64, i64)>);
impl Activity {
    pub fn add(&mut self, time: i64) {
        let (first, last) = self.0.unwrap_or((time, time));
        self.0 = Some((first.min(time), last.max(time)));
    }
    pub fn join(&mut self, other: Self) {
        for time in other.times() {
            self.add(time);
        }
    }
    pub fn times(self) -> impl Iterator<Item = i64> {
        self.0.into_iter().flat_map(|(first, last)| [first, last])
    }
    pub fn is_empty(self) -> bool {
        self.0.is_none()
    }
}
impl FromIterator<i64> for Activity {
    fn from_iter<T: IntoIterator<Item = i64>>(times: T) -> Self {
        let mut activity = Self::default();
        times.into_iter().for_each(|time| activity.add(time));
        activity
    }
}

/// Attached to the error when the saved copy of one chat can't be read. Other chats may be fine.
#[derive(Debug)]
pub struct Unreadable {
    pub chat: i64,
}
impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "cannot read saved chat {}", self.chat)
    }
}

/// Names one original for good, even when its file moves or is compressed.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceId {
    pub store: App,
    pub id: String,
}
impl SourceId {
    pub fn new(store: App, id: impl Into<String>) -> Self {
        Self {
            store,
            id: id.into(),
        }
    }
    pub fn of_reference(reference: &str) -> Result<Self> {
        let (source, _) = reference
            .rsplit_once('.')
            .with_context(|| format!("{reference:?} has no position"))?;
        source.parse()
    }
}
impl fmt::Display for SourceId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}:{}", self.store, self.id)
    }
}
impl FromStr for SourceId {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        let (store, id) = s
            .split_once(':')
            .with_context(|| format!("{s:?} names no store"))?;
        Ok(Self::new(store.parse()?, id))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    pub cached_in: i64,
    pub uncached_in: i64,
    pub output: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Finished {
    pub at: i64,
    pub how: FinishedHow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Details {
    pub app: App,
    pub kind: ChatKind,
    /// The number of the chat that started this one.
    pub started_by: Option<i64>,
    pub git: Git,
    pub title: Option<String>,
    pub project: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub finished: Option<Finished>,
    pub tokens: Tokens,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chat {
    pub id: i64,
    pub details: Details,
    /// When it began and was last active, which can be a tool call that is not saved. None while
    /// nothing has happened in it.
    pub started_at: Option<i64>,
    pub last_at: Option<i64>,
    /// When its last original went. None while the chat is live.
    pub deleted_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub id: SourceId,
    pub chat: i64,
    /// The log's path, or the thread or session ID again for a database.
    pub location: String,
    /// How far it has been saved, in the words of the code that reads it.
    pub read_up_to: String,
    pub checked_at: Option<i64>,
    /// When it was found missing or deleted. None while it exists.
    pub gone_at: Option<i64>,
    pub tokens: Tokens,
}
