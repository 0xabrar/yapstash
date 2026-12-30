use anyhow::{ensure, Context, Result};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use store::{App, Details, Entry, Filter, Found, Reader, SourceId};

pub struct Chat {
    pub id: i64,
    pub sources: Vec<SourceId>,
    pub about: Details,
    pub started_at: Option<i64>,
    pub last_at: i64,
    pub deleted_at: i64,
}
impl Chat {
    pub fn key(&self) -> String {
        self.sources[0].to_string()
    }

    pub fn visible_in(&self, db: &Reader) -> Result<bool> {
        for source in &self.sources {
            if db.searchable_chat_id(source)? != Some(self.id) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

pub struct History {
    pub budget: crate::parallel::Budget,
    pub db: Reader,
}

impl History {
    pub fn open(db: &Path) -> Result<Self> {
        let budget = crate::parallel::Budget::acquire()
            .context("cannot reach the local yapstash scheduler (requires Unix socket access)")?;
        let db = Reader::open(db)?;
        Ok(Self { budget, db })
    }

    pub fn chats(&self, ids: Option<&[i64]>) -> Result<Vec<Chat>> {
        let mut threads = HashMap::<i64, (Vec<SourceId>, i64)>::new();
        self.db.searchable_listings(ids, |source| {
            let (sources, latest) = threads
                .entry(source.chat)
                .or_insert_with(|| (vec![], source.gone_at));
            sources.push(source.id);
            *latest = (*latest).max(source.gone_at);
        })?;
        let mut chats = Vec::new();
        for chat in self.db.chats_among(ids)? {
            let Some((sources, deleted_at)) = threads.remove(&chat.id) else {
                continue;
            };
            chats.push(Chat {
                id: chat.id,
                sources,
                about: chat.details,
                started_at: chat.started_at,
                last_at: chat.last_at.unwrap_or_default(),
                deleted_at,
            });
        }
        chats.sort_by_cached_key(|c| (std::cmp::Reverse(c.last_at), c.key()));
        Ok(chats)
    }

    pub fn starter(&self, chat: &Chat) -> Result<Option<Chat>> {
        let Some(parent) = chat.about.started_by else {
            return Ok(None);
        };
        Ok(self.chats(Some(&[parent]))?.pop())
    }

    pub fn started(&self, chat: &Chat) -> Result<Vec<Chat>> {
        let mut started = self.chats(Some(&self.db.started_by(&[chat.id])?))?;
        started.sort_by_key(|c| c.started_at);
        Ok(started)
    }

    pub fn descendants(&self, root: &Chat) -> Result<Vec<Chat>> {
        let mut descendants = Vec::new();
        let mut seen = HashSet::from([root.id]);
        let mut parents = vec![root.id];
        while !parents.is_empty() {
            let mut children = self.db.started_by(&parents)?;
            children.retain(|id| seen.insert(*id));
            let children = self.chats(Some(&children))?;
            parents = children.iter().map(|c| c.id).collect();
            descendants.extend(children);
        }
        Ok(descendants)
    }

    pub fn resolve(&self, name: &str) -> Result<Chat> {
        let id = name.strip_prefix("t3:").unwrap_or(name);
        let source = SourceId::new(App::T3, id);
        let found = if let Some(chat) = self.db.searchable_chat_id(&source)? {
            Some((chat, source))
        } else if id.is_empty() {
            None
        } else {
            let mut matches = self.db.first_two_searchable_matches(id)?;
            ensure!(matches.len() <= 1,
                "several chats start with {name}. Use more of the ID. For the agents that one chat \
                 started use search --started-by CHAT");
            matches.pop()
        };
        let (id, source) = found.with_context(|| {
            format!(
                "unknown chat {name}. Use the ID from a result, which is its reference without \
             the part after the last dot. To find a chat use search WORDS, or search WORDS \
             --titles"
            )
        })?;
        let mut chat = self
            .chats(Some(&[id]))?
            .pop()
            .context("missing saved chat")?;
        chat.sources = vec![source];
        Ok(chat)
    }
}

pub fn scan_without_copies(
    db: &Reader,
    chat: &Chat,
    filter: &Filter,
    found: Option<&Found>,
    mut emit: impl FnMut(Entry) -> Result<bool>,
) -> Result<()> {
    let mut last: Option<(SourceId, Option<i64>)> = None;
    db.scan_found(chat.id, filter, found, |entry| {
        let Some((id, _)) = entry
            .reference
            .strip_prefix("t3:")
            .and_then(|r| r.rsplit_once('.'))
        else {
            return Ok(true);
        };
        if !chat.sources.iter().any(|source| source.id == id) {
            return Ok(true);
        }
        if let Some(from) = &entry.copied_from {
            if last.as_ref().is_none_or(|(id, _)| id != from) {
                last = Some((from.clone(), db.chat_of(from)?));
            }
            if matches!(last, Some((_, Some(id))) if id != chat.id) {
                return Ok(true);
            }
        }
        emit(entry)
    })
}
