use super::{Block, Hash, Message, MAX_EVIDENCE};
use crate::{claude_records, unique::Unique, Found};
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, sync::LazyLock};
use store::SourceId;

struct Header {
    parent: String,
    hash: String,
    broken: Hash,
}

const CLOSE_SYSTEM_TEXT_BLOCK: &str = r#""}]}}"#;

impl Header {
    fn parse(raw: &[u8], session: &str) -> Option<Self> {
        static USER: LazyLock<Regex> = LazyLock::new(|| {
            let uuid = "[a-fA-F0-9]{8}(?:-[a-fA-F0-9]{4}){3}-[a-fA-F0-9]{12}";
            Regex::new(&format!(r#"^\{{"parentUuid":"({uuid})","isSidechain":false,"promptId":"{uuid}","type":"user","message":\{{"role":"user","content":\[\{{""#)).unwrap()
        });
        let line = std::str::from_utf8(raw).ok()?;
        let captures = USER.captures(line)?;
        let fragment = &line[captures.get(0)?.end()..];
        let Unique(row) =
            serde_json::from_str(&[fragment, CLOSE_SYSTEM_TEXT_BLOCK].concat()).ok()?;
        if !fragment.starts_with('{')
            || row["type"] != "api-request-shape"
            || row["sessionId"] != session
            || row.get("agentId").is_some()
            || row.get("isSidechain").is_some_and(|v| v != false)
            || !claude_records::request("api-request-shape", &row)
            || row["shape"].get("tools").is_some()
            || !row["shape"]["system"]
                .as_array()?
                .iter()
                .all(claude_records::text)
        {
            return None;
        }
        Some(Self {
            parent: captures[1].to_owned(),
            hash: row["shapeHash"].as_str()?.to_owned(),
            broken: Sha256::digest(raw).into(),
        })
    }
}

pub(super) struct Replay<'a> {
    found: &'a Found,
    ran: &'a [(SourceId, String)],
    header: Header,
    shape_seen: bool,
    seen: HashSet<Hash>,
    tool: Option<String>,
    result: bool,
}

impl<'a> Replay<'a> {
    pub(super) fn parse(
        raw: &[u8],
        found: &'a Found,
        ran: &'a [(SourceId, String)],
    ) -> Option<Self> {
        Some(Self {
            found,
            ran,
            header: Header::parse(raw, &found.id.id)?,
            shape_seen: false,
            seen: HashSet::new(),
            tool: None,
            result: false,
        })
    }

    pub(super) fn at_cut(&self, raw: &[u8]) -> bool {
        self.tool.is_some() && self.header.broken == Hash::from(Sha256::digest(raw))
    }

    pub(super) fn complete(&self) -> bool {
        self.result && self.shape_seen
    }

    pub(super) fn observe(&mut self, row: &Value, before: bool) -> Option<()> {
        let session = self.found.id.id.as_str();
        if row.get("agentId").is_some() {
            return None;
        }
        if row["type"] == "api-request-shape" && row["shapeHash"] == self.header.hash {
            if row["sessionId"] != session || !claude_records::request("api-request-shape", row) {
                return None;
            }
            self.shape_seen = true;
        }
        let message = &row["message"];
        let parts = message["content"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if row["uuid"] == self.header.parent {
            let [part] = parts else { return None };
            let id = part["id"].as_str()?;
            if !before
                || self.tool.is_some()
                || self.seen.contains(&Hash::from(Sha256::digest(id)))
                || row["type"] != "assistant"
                || row["sessionId"] != session
                || message["role"] != "assistant"
                || claude_records::call_key(part).is_none()
                || !paired(self.found, self.ran, id)
            {
                return None;
            }
            self.tool = Some(id.to_owned());
            return Some(());
        }
        if row["type"] != "assistant" && row["type"] != "user" {
            return Some(());
        }
        let mut matching = false;
        for part in parts {
            let id = match part["type"].as_str() {
                Some("tool_use" | "server_tool_use") => part["id"].as_str()?,
                Some("tool_result") => part["tool_use_id"].as_str()?,
                _ => continue,
            };
            match self.tool.as_deref() {
                None => {
                    self.seen.insert(Sha256::digest(id).into());
                    if self.seen.len() > MAX_EVIDENCE {
                        return None;
                    }
                }
                Some(tool) if id == tool => {
                    if part["type"] != "tool_result" {
                        return None;
                    }
                    matching = true;
                }
                _ => {}
            }
        }
        let related = row["parentUuid"] == self.header.parent
            || row["sourceToolAssistantUUID"] == self.header.parent;
        if !(matching || related && row["type"] == "user") {
            return Some(());
        }
        let result: Message = serde_json::from_value(message.clone()).ok()?;
        let [block @ Block::ToolResult { tool_use_id, .. }] = result.content.as_slice() else {
            return None;
        };
        if before
            || self.result
            || row["type"] != "user"
            || result.role != "user"
            || row.get("text").is_some()
            || row.get("content").is_some()
            || row.get("isMeta").is_some_and(|v| v != false)
            || row.get("isCompactSummary").is_some_and(|v| v != false)
            || row["sessionId"] != session
            || row["parentUuid"] != self.header.parent
            || row["sourceToolAssistantUUID"] != self.header.parent
            || self.tool.as_ref() != Some(tool_use_id)
            || block.evidence().is_none()
        {
            return None;
        }
        self.result = true;
        Some(())
    }
}

fn paired(found: &Found, ran: &[(SourceId, String)], id: &str) -> bool {
    let is_it = |(session, call): &&(SourceId, String)| *session == found.id && call == id;
    !id.trim().is_empty() && ran.iter().filter(is_it).count() == 1
}
