use crate::{Filter, Reader, Who};
use anyhow::{ensure, Context, Result};
use rusqlite::{params_from_iter, Connection};
use std::collections::{HashMap, HashSet};

const STEMMED_TOKENIZER: &str = "porter unicode61";
const UNSTEMMED_TOKENIZER: &str = "unicode61";
const MAX_SPELLINGS_PER_PART: usize = 500;
const HIGHLIGHT_CHUNK_BYTES: usize = 4 << 10;
const UNREAD: &str = "SELECT count(*) FROM unread";

/// The entries that can match a search. Everything else is ruled out.
pub struct Found {
    pub(crate) generation: i64,
    chats: HashSet<i64>,
    entries: HashSet<i64>,
    last_indexed_entry: i64,
}
impl Found {
    /// The chats that have any.
    pub fn chats(&self) -> &HashSet<i64> {
        &self.chats
    }
    pub(crate) fn has(&self, entry: i64) -> bool {
        entry > self.last_indexed_entry || self.entries.contains(&entry)
    }
}

pub struct Words;

/// How many of the words each message and title has.
pub struct Matches {
    generation: i64,
    hits_by_chat: HashMap<i64, HashMap<i64, u8>>,
    titles: HashMap<i64, u8>,
    /// The words, the one in the fewest messages first.
    pub rarest: Vec<String>,
    pub unread_blocks: usize,
}
impl Matches {
    pub fn chats(&self) -> HashSet<i64> {
        self.hits_by_chat
            .keys()
            .chain(self.titles.keys())
            .copied()
            .collect()
    }
    /// The most words that one message or the title of a chat has, but fewer than `below`.
    pub fn most(&self, chat: i64, below: usize) -> Option<usize> {
        let entries = self
            .hits_by_chat
            .get(&chat)
            .into_iter()
            .flat_map(HashMap::values);
        let all = entries.chain(self.titles.get(&chat));
        all.map(|n| usize::from(*n))
            .filter(|n| (1..below).contains(n))
            .max()
    }
    pub fn title(&self, chat: i64) -> usize {
        self.titles.get(&chat).map_or(0, |n| usize::from(*n))
    }
    /// The messages of a chat that have this many of the words, to scan for.
    pub fn with(&self, chat: i64, count: usize) -> Found {
        let entries = self
            .hits_by_chat
            .get(&chat)
            .into_iter()
            .flatten()
            .filter_map(|(&id, &n)| (usize::from(n) == count).then_some(id));
        Found {
            generation: self.generation,
            chats: HashSet::from([chat]),
            entries: entries.collect(),
            last_indexed_entry: i64::MAX,
        }
    }
}

impl Words {
    /// The words of some text, as the index splits it. Of those that differ only in their ending
    /// it gives the first.
    pub fn split(text: &str) -> Result<Vec<String>> {
        let db = Connection::open_in_memory()?;
        for (table, how) in [("whole", UNSTEMMED_TOKENIZER), ("cut", STEMMED_TOKENIZER)] {
            db.execute_batch(&format!(
                "CREATE VIRTUAL TABLE {table} USING fts5(text, tokenize='{how}');
                 CREATE VIRTUAL TABLE {table}_words USING fts5vocab({table}, instance)"
            ))?;
            db.execute(&format!("INSERT INTO {table} VALUES(?)"), [text])?;
        }
        let mut whole = db.prepare("SELECT term FROM whole_words ORDER BY offset")?;
        let mut cut = db.prepare("SELECT term FROM cut_words ORDER BY offset")?;
        let whole = whole.query_map([], |r| r.get::<_, String>(0))?;
        let cut = cut.query_map([], |r| r.get::<_, String>(0))?;
        let (mut seen, mut words) = (HashSet::new(), vec![]);
        for (word, cut) in whole.zip(cut) {
            let word = word?;
            // Some emoji leave a mark behind that nobody would look for.
            if word.contains(char::is_alphanumeric) && seen.insert(cut?) {
                words.push(word);
            }
        }
        Ok(words)
    }

    /// Where the first of these words is in a text that has any of them.
    pub fn place(text: &str, words: &[String]) -> Result<Option<usize>> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(&format!(
            "CREATE VIRTUAL TABLE t USING fts5(text, tokenize='{STEMMED_TOKENIZER}')"
        ))?;
        // SQLite marks every match, which takes long when there are many. So it gets the text in
        // pieces that end where a word does, and marks only the first one that matches.
        let mut start = 0;
        while start < text.len() {
            let rest = &text.as_bytes()[start..];
            let is_end = |b: &u8| b.is_ascii() && !b.is_ascii_alphanumeric();
            let end = rest.iter().skip(HIGHLIGHT_CHUNK_BYTES).position(is_end);
            let end = end.map_or(text.len(), |n| start + HIGHLIGHT_CHUNK_BYTES + n);
            db.prepare_cached("INSERT INTO t(rowid,text) VALUES(?,?)")?
                .execute((start as i64, &text[start..end]))?;
            start = end;
        }
        let mark = ('\u{e000}'..).find(|c| !text.contains(*c));
        let mark = mark.context("no character is left to mark a word")?;
        let mut query = db.prepare(
            "SELECT rowid,highlight(t,0,?,'') FROM t WHERE t MATCH ? ORDER BY rowid LIMIT 1",
        )?;
        for word in words {
            let mut rows = query.query((mark.to_string(), quoted(word)))?;
            if let Some(row) = rows.next()? {
                let place = row.get_ref(1)?.as_str()?.find(mark);
                return Ok(place
                    .map(|n| row.get::<_, i64>(0).map(|start| start as usize + n))
                    .transpose()?);
            }
        }
        Ok(None)
    }
}

impl Reader {
    /// The entries that can match a filter. None when it says nothing that the index could rule
    /// out: it knows no regular expression, and has only those injected entries that name an agent.
    /// A filter without kinds asks for every entry, so it gets None too. A filter for everyone that
    /// names its kinds doesn't find the other injected entries.
    pub fn exact(&self, filter: &Filter) -> Result<Option<Found>> {
        let Some((terms, all)) = filter.pattern.as_ref().and_then(|p| p.literals()) else {
            return Ok(None);
        };
        if filter.kinds.is_empty() || filter.who.contains(&Who::Injected) {
            return Ok(None);
        }
        let asked = terms.iter().map(|term| self.ask(term));
        let asked: Vec<Vec<String>> = asked.collect::<Result<_>>()?;
        if asked.iter().all(Vec::is_empty) || !all && asked.iter().any(Vec::is_empty) {
            return Ok(None);
        }
        let asked = asked.into_iter().filter(|words| !words.is_empty());
        let asked: Vec<_> = asked.map(|words| words.join(" AND ")).collect();
        let asked = asked.join(if all { " AND " } else { ") OR (" });
        let mut entries: HashSet<i64> = self.numbers(
            "SELECT rowid FROM said WHERE said MATCH ?",
            Some(format!("({asked})")),
        )?;
        entries.extend(self.numbers::<Vec<_>>("SELECT entry FROM unsure", None)?);
        entries.extend(self.numbers::<Vec<_>>(
            "SELECT id FROM entries WHERE block_id IN (SELECT block FROM unread)",
            None,
        )?);
        self.found(entries).map(Some)
    }

    /// The entries that stand for a damaged record.
    pub fn damaged(&self) -> Result<Found> {
        self.found(self.numbers("SELECT entry FROM damaged", None)?)
    }

    fn numbers<T: FromIterator<i64>>(&self, sql: &str, asked: Option<String>) -> Result<T> {
        let mut query = self.db.prepare_cached(sql)?;
        let numbers = query.query_map(params_from_iter(asked), |r| r.get(0))?;
        Ok(numbers.collect::<rusqlite::Result<_>>()?)
    }

    fn found(&self, entries: HashSet<i64>) -> Result<Found> {
        let mut query = self.db.prepare_cached(
            "SELECT DISTINCT b.chat_id FROM entries e JOIN blocks b ON b.id=e.block_id
             WHERE e.id IN (SELECT value FROM json_each(?))",
        )?;
        let chats = query
            .query_map([serde_json::to_string(&entries)?], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Found {
            generation: self.generation()?,
            chats,
            entries,
            last_indexed_entry: self.db.query_row(
                "SELECT coalesce(max(id),0) FROM entries",
                [],
                |r| r.get(0),
            )?,
        })
    }

    fn ask(&self, term: &str) -> Result<Vec<String>> {
        if term.contains(is_odd) {
            return Ok(vec![]);
        }
        let words = tokens(term)?;
        let is_open =
            |c: Option<char>| c.is_some_and(|c| !c.is_ascii() || c.is_ascii_alphanumeric());
        let (start, end) = (
            is_open(term.chars().next()),
            is_open(term.chars().next_back()),
        );
        let last = words.len().saturating_sub(1);
        let mut asked = vec![];
        for (n, word) in words.into_iter().enumerate() {
            let which = match (start && n == 0, end && n == last) {
                (false, false) => {
                    asked.push(quoted(&word));
                    continue;
                }
                (false, true) => "word>=?1 AND word<?1||char(1114111)",
                (true, false) => "substr(word,-length(?1))=?1",
                (true, true) => "instr(word,?1)",
            };
            let sql = format!(
                "SELECT word FROM whole WHERE {which} LIMIT {}",
                MAX_SPELLINGS_PER_PART + 1
            );
            let mut query = self.db.prepare_cached(&sql)?;
            let longer = query.query_map([&word], |r| r.get::<_, String>(0))?;
            let mut longer: Vec<String> = longer.collect::<rusqlite::Result<_>>()?;
            if longer.len() > MAX_SPELLINGS_PER_PART {
                continue;
            }
            longer.push(word);
            let longer: Vec<_> = longer.iter().map(|w| quoted(w)).collect();
            asked.push(format!("({})", longer.join(" OR ")));
        }
        Ok(asked)
    }

    /// Looks up words that [`Words::split`] gave.
    pub fn find(&self, words: &[String]) -> Result<Matches> {
        ensure!(words.len() <= usize::from(u8::MAX), "too many words");
        self.look_up(words)
            .context("cannot read the word index. Run `logtrim rebuild-index`")
    }

    fn look_up(&self, words: &[String]) -> Result<Matches> {
        let mut hits_by_chat: HashMap<i64, HashMap<i64, u8>> = HashMap::new();
        let mut titles = HashMap::new();
        let mut rarest = vec![];
        let mut said = self.db.prepare(
            "SELECT b.chat_id,e.id FROM said JOIN entries e ON e.id=said.rowid
                      JOIN blocks b ON b.id=e.block_id WHERE said MATCH ?",
        )?;
        let mut titled = self
            .db
            .prepare("SELECT rowid FROM titles WHERE titles MATCH ?")?;
        for word in words {
            let quoted = quoted(word);
            let mut count = 0;
            let mut rows = said.query([&quoted])?;
            while let Some(row) = rows.next()? {
                *hits_by_chat
                    .entry(row.get(0)?)
                    .or_default()
                    .entry(row.get(1)?)
                    .or_default() += 1;
                count += 1;
            }
            let mut rows = titled.query([&quoted])?;
            while let Some(row) = rows.next()? {
                *titles.entry(row.get(0)?).or_default() += 1;
            }
            rarest.push((count, word.clone()));
        }
        rarest.sort_by_key(|(count, _)| *count);

        Ok(Matches {
            generation: self.generation()?,
            hits_by_chat,
            titles,
            rarest: rarest.into_iter().map(|(_, word)| word).collect(),
            unread_blocks: self.db.query_row(UNREAD, [], |r| r.get(0))?,
        })
    }
}

/// Letters that `regex` takes for the same as another one, and the index doesn't. SQLite knows an
/// older Unicode. All are rare, so a message that has one is never ruled out.
pub(crate) fn is_odd(c: char) -> bool {
    matches!(c,
        '\u{345}' | '\u{3f3}' | '\u{528}'..='\u{52f}' | '\u{13f8}'..='\u{13fd}'
        | '\u{1c80}'..='\u{1cbf}' | '\u{1fd3}' | '\u{1fe3}' | '\u{2c5f}'
        | '\u{a64a}'..='\u{a64b}' | '\u{a698}'..='\u{a69b}' | '\u{a790}'..='\u{a7ff}'
        | '\u{ab53}'..='\u{abbf}' | '\u{fb06}' | '\u{10480}'..='\u{1efff}')
}

fn quoted(word: &str) -> String {
    format!("\"{word}\"")
}

fn tokens(text: &str) -> Result<Vec<String>> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(&format!(
        "CREATE VIRTUAL TABLE t USING fts5(text, tokenize='{UNSTEMMED_TOKENIZER}');
         CREATE VIRTUAL TABLE v USING fts5vocab(t, instance)"
    ))?;
    db.execute("INSERT INTO t VALUES(?)", [text])?;
    let mut query = db.prepare("SELECT term FROM v ORDER BY offset")?;
    let words = query.query_map([], |r| r.get(0))?;
    Ok(words.collect::<rusqlite::Result<_>>()?)
}

impl Reader {
    fn generation(&self) -> Result<i64> {
        Ok(self
            .db
            .query_row("SELECT generation FROM info", [], |r| r.get(0))?)
    }
    pub(crate) fn check_generation(&self, generation: i64) -> Result<()> {
        ensure!(
            generation == self.generation()?,
            "the saved chats changed during the search. Try again"
        );
        Ok(())
    }
}

#[cfg(test)]
#[path = "words_tests.rs"]
mod tests;
