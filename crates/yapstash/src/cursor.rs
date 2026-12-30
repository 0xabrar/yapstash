use crate::{args::Search, digest, history::Chat};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{cmp::Reverse, collections::HashSet};

const VERSION: &str = "v5";
const INVALID: &str = "invalid cursor or different query. Restart search";

const LATE: i64 = 10 * 60 * 1000;
const ACTIVE: i64 = 24 * 3600 * 1000;
const ACTIVE_MAX: usize = 16;

type Place = (i64, String);
fn place(chat: &Chat) -> Place {
    (chat.last_at, chat.key())
}
fn is_after(a: &Place, b: &Place) -> bool {
    (Reverse(a.0), &a.1) > (Reverse(b.0), &b.1)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Token {
    #[serde(rename = "t")]
    as_of: i64,
    #[serde(rename = "u", default, skip_serializing_if = "Option::is_none")]
    ahead: Option<i64>,
    #[serde(rename = "a")]
    after: Option<Place>,
    #[serde(rename = "c")]
    chat: String,
    #[serde(rename = "r")]
    reference: String,
    #[serde(rename = "s", default, skip_serializing_if = "String::is_empty")]
    seen: String,
}

fn short(chat: &str) -> String {
    digest(chat)[..8].to_string()
}

pub struct Plan {
    pub order: Vec<usize>,
    pub resume: Option<String>,
    as_of: i64,
    ahead: Option<i64>,
    after: Option<Place>,
    seen: HashSet<String>,
}

impl Plan {
    pub fn fresh(chats: &[Chat], now: i64) -> Self {
        Self {
            order: (0..chats.len()).collect(),
            resume: None,
            as_of: now,
            ahead: chats.iter().map(|c| c.last_at).max().filter(|t| *t > now),
            after: None,
            seen: HashSet::new(),
        }
    }

    pub fn until(&self) -> i64 {
        self.ahead.unwrap_or(self.as_of)
    }

    fn is_changed(&self, chat: &Chat) -> bool {
        chat.last_at > self.as_of - LATE
    }

    pub fn decode(tag: &str, token: &str, chats: &[Chat]) -> Result<Self> {
        let (version, rest) = token.split_once('-').context(INVALID)?;
        ensure!(
            version == VERSION,
            "unsupported cursor version. Restart search"
        );
        let (sig, raw) = rest.split_once('-').context(INVALID)?;
        ensure!(
            token.len() < 16384 && digest(&format!("{tag}{raw}")) == sig,
            INVALID
        );
        let token: Token = serde_json::from_slice(&unbase64(raw)?).context(INVALID)?;
        ensure!(token.seen.is_ascii(), INVALID);
        let seen = token.seen.as_bytes().chunks(8);
        let mut plan = Self {
            order: vec![],
            resume: None,
            as_of: token.as_of,
            ahead: token.ahead,
            after: token.after,
            seen: seen
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .collect(),
        };
        if let Some(index) = chats.iter().position(|c| c.key() == token.chat) {
            plan.order.push(index);
            plan.resume = Some(token.reference);
        }
        let current = short(&token.chat);
        let rest = |changed: bool| {
            let left = chats.iter().enumerate().filter(|(_, c)| {
                let hash = short(&c.key());
                let old = plan.after.as_ref().is_none_or(|a| is_after(&place(c), a));
                hash != current
                    && plan.is_changed(c) == changed
                    && if changed {
                        !plan.seen.contains(&hash)
                    } else {
                        old
                    }
            });
            left.map(|(i, _)| i).collect::<Vec<_>>()
        };
        let (changed, older) = (rest(true), rest(false));
        plan.order.extend(changed);
        plan.order.extend(older);
        plan.seen.insert(current);
        Ok(plan)
    }

    pub fn encode(
        &self,
        tag: &str,
        chats: &[Chat],
        at: usize,
        reference: String,
    ) -> Result<String> {
        let mut after = self.after.clone();
        let mut seen: Vec<_> = self.seen.iter().cloned().collect();
        seen.sort_unstable();
        let mut active = seen.len();
        for &i in &self.order[..=at] {
            let chat = &chats[i];
            let changed = self.is_changed(chat);
            if !changed && after.as_ref().is_none_or(|a| is_after(&place(chat), a)) {
                after = Some(place(chat));
            }
            let recent = active < ACTIVE_MAX && self.as_of - chat.last_at < ACTIVE;
            let hash = short(&chat.key());
            if (changed || recent) && !self.seen.contains(&hash) {
                active += usize::from(!changed);
                seen.push(hash);
            }
        }
        let token = Token {
            as_of: self.as_of,
            ahead: self.ahead,
            after,
            chat: chats[self.order[at]].key(),
            reference,
            seen: seen.concat(),
        };
        let payload = base64(&serde_json::to_vec(&token)?);
        let sig = digest(&format!("{tag}{payload}"));
        Ok(format!("{VERSION}-{sig}-{payload}"))
    }
}

pub struct ChatsPassed(pub usize);
impl ChatsPassed {
    fn sign(tag: &str, place: &str) -> String {
        digest(&format!("{tag}{place}"))
    }
    pub fn encode(&self, tag: &str, state: &str) -> String {
        let place = format!("{state}-{}", self.0);
        format!("w1-{}-{place}", Self::sign(tag, &place))
    }
    pub fn decode(tag: &str, token: &str, state: &str) -> Result<Self> {
        let rest = token.strip_prefix("w1-").context(INVALID)?;
        let (sign, place) = rest.split_once('-').context(INVALID)?;
        ensure!(Self::sign(tag, place) == sign, INVALID);
        let (before, count) = place.rsplit_once('-').context(INVALID)?;
        ensure!(
            before == state,
            "the saved chats changed since the last page. Restart search"
        );
        Ok(Self(count.parse()?))
    }
}

pub fn page_tag(a: &Search) -> String {
    let query = Search {
        cursor: None,
        limit: None,
        chars: None,
        full: false,
        ..a.clone()
    };
    digest(&format!("{VERSION}{query:?}"))
}
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_.";
fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 4 / 3 + 3);
    for chunk in bytes.chunks(3) {
        let word = chunk
            .iter()
            .fold(0u32, |w, b| w << 8 | u32::from(*b))
            .wrapping_shl(8 * (3 - chunk.len() as u32));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(word >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}
fn unbase64(text: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    for chunk in text.as_bytes().chunks(4) {
        let mut word = 0u32;
        for b in chunk {
            let value = ALPHABET.iter().position(|x| x == b).context(INVALID)?;
            word = word << 6 | value as u32;
        }
        word <<= 6 * (4 - chunk.len());
        out.extend(&word.to_be_bytes()[1..chunk.len()]);
    }
    Ok(out)
}
