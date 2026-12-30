use crate::{Entry, EntryKind, Who};
use anyhow::{ensure, Result};
use regex::{RegexSet, RegexSetBuilder};

#[derive(Clone, Default)]
pub struct Filter {
    /// Both ends are included.
    pub since: Option<i64>,
    pub until: Option<i64>,
    /// Empty means everyone.
    pub who: Vec<Who>,
    /// Empty means every kind.
    pub kinds: Vec<EntryKind>,
    pub pattern: Option<Pattern>,
}
impl Filter {
    pub(crate) fn wants(&self, who: Who, kind: EntryKind) -> bool {
        (self.who.is_empty() || self.who.contains(&who))
            && (self.kinds.is_empty() || self.kinds.contains(&kind))
    }
    pub(crate) fn timely(&self, time: i64) -> bool {
        self.since.is_none_or(|t| time >= t) && self.until.is_none_or(|t| time <= t)
    }
    pub fn accepts(&self, e: &Entry) -> bool {
        self.wants(e.who, e.kind)
            && self.timely(e.time)
            && self.pattern.as_ref().is_none_or(|p| p.accepts(&e.text))
    }
}

/// Case-insensitive terms that one entry's text has to contain.
#[derive(Clone)]
pub struct Pattern {
    terms: RegexSet,
    plain: Option<Vec<String>>,
    all: bool,
}
impl Pattern {
    /// Plain substrings. `all` asks for every term in the same entry, otherwise any will do.
    pub fn literal<S: AsRef<str>>(terms: &[S], all: bool) -> Result<Self> {
        let escaped: Vec<_> = terms.iter().map(|t| regex::escape(t.as_ref())).collect();
        Ok(Self {
            plain: Some(terms.iter().map(|t| t.as_ref().to_owned()).collect()),
            ..Self::regex(&escaped, all)?
        })
    }
    pub fn regex<S: AsRef<str>>(terms: &[S], all: bool) -> Result<Self> {
        ensure!(
            terms.iter().all(|t| !t.as_ref().is_empty()) && !terms.is_empty(),
            "a pattern needs terms that are not empty"
        );
        let terms = RegexSetBuilder::new(terms).case_insensitive(true).build()?;
        Ok(Self {
            terms,
            plain: None,
            all,
        })
    }
    pub(crate) fn literals(&self) -> Option<(&[String], bool)> {
        Some((self.plain.as_deref()?, self.all))
    }
    /// Which terms a text contains, by position. None when that is not enough to match.
    pub fn hits(&self, text: &str) -> Option<Vec<usize>> {
        let hits: Vec<_> = self.terms.matches(text).into_iter().collect();
        let enough = if self.all { self.terms.len() } else { 1 };
        (hits.len() >= enough).then_some(hits)
    }
    pub(crate) fn accepts(&self, text: &str) -> bool {
        if self.all {
            self.hits(text).is_some()
        } else {
            self.terms.is_match(text)
        }
    }
}
