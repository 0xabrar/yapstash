use crate::{Found, CUT_OFF};
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::LazyLock,
};
use store::{Entry, EntryKind, Who};

pub(super) fn text(v: &Value) -> bool {
    only(v, &["type", "text"]) && v["type"] == "text" && v["text"].is_string()
}

fn image(part: &Value) -> bool {
    let s = &part["source"];
    only(part, &["type", "source"])
        && part["type"] == "image"
        && only(s, &["type", "data", "media_type"])
        && s["type"] == "base64"
        && named(&s["data"])
        && s["media_type"]
            .as_str()
            .is_some_and(|m| m.starts_with("image/"))
}

fn reference(part: &Value) -> bool {
    only(part, &["type", "tool_name"])
        && part["type"] == "tool_reference"
        && named(&part["tool_name"])
}

pub(super) fn tool_result(v: &Value) -> bool {
    v.is_string()
        || v.as_array()
            .is_some_and(|items| items.iter().all(|p| text(p) || image(p) || reference(p)))
}

pub(super) fn after_cut<'a>(raw: &'a [u8], entry: &Entry) -> Option<&'a [u8]> {
    if entry.who != Who::Injected || entry.kind != EntryKind::Message || entry.copied_from.is_some()
    {
        return None;
    }
    let prefix = entry
        .text
        .strip_prefix(CUT_OFF)?
        .strip_prefix('\n')?
        .as_bytes();
    if prefix.is_empty()
        || prefix.len() > crate::logs::LONGEST_HALF
        || !serde_json::from_slice::<Value>(prefix).is_err_and(|e| e.is_eof())
    {
        return None;
    }
    let suffix = raw.trim_ascii_start().strip_prefix(prefix)?;
    suffix.starts_with(b"{\"").then_some(suffix)
}

pub const KINDS: [&str; 7] = [
    "frame-link",
    "artifact-comment-monitor",
    "call-started",
    "api-request",
    "api-request-route",
    "api-request-shape",
    "api-request-blob",
];
const MAX_BLOCKS: usize = 16384;
type Hash = [u8; 32];

fn digest(v: &Value) -> Hash {
    Sha256::digest(v.to_string()).into()
}

fn hash_field(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn only(row: &Value, fields: &[&str]) -> bool {
    row.as_object()
        .is_some_and(|m| m.keys().all(|key| fields.contains(&key.as_str())))
}

fn stamped(row: &Value) -> bool {
    row["timestamp"]
        .as_str()
        .is_some_and(|time| chrono::DateTime::parse_from_rfc3339(time).is_ok())
}

fn named(v: &Value) -> bool {
    v.as_str().is_some_and(|s| !s.trim().is_empty())
}

fn frame_link(row: &Value) -> bool {
    static HTTPS: LazyLock<Regex> = LazyLock::new(|| {
        let label = r"[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?";
        Regex::new(&format!(
            r"^https://{label}(?:\.{label})*(?:[/?#][^\s\p{{Cc}}\\]*)?$"
        ))
        .unwrap()
    });
    let Some(count) = row["artifactCount"].as_u64() else {
        return false;
    };
    if !stamped(row) {
        return false;
    }
    if only(row, &["type", "sessionId", "timestamp", "artifactCount"]) {
        return true;
    }
    count > 0
        && only(
            row,
            &[
                "type",
                "sessionId",
                "timestamp",
                "artifactCount",
                "path",
                "frameUrl",
                "title",
            ],
        )
        && named(&row["title"])
        && row["path"].as_str().is_some_and(|path| {
            path.starts_with('/') && path.ends_with(".html") && !path.contains(char::is_control)
        })
        && row["frameUrl"]
            .as_str()
            .is_some_and(|url| HTTPS.is_match(url))
}

fn armed_artifact(id: &str, artifact: &Value) -> bool {
    static UUID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$").unwrap());
    UUID.is_match(id)
        && only(artifact, &["state", "writtenAtMs", "title"])
        && artifact["state"] == "armed"
        && artifact["writtenAtMs"].as_u64().is_some_and(|ms| ms > 0)
        && named(&artifact["title"])
}

pub(super) fn request(kind: &str, row: &Value) -> bool {
    let fields: &[&str] = match kind {
        "api-request-route" => &["provider", "credential"],
        "api-request-blob" => &["hash", "message"],
        "api-request-shape" => &["shapeHash", "shape", "timestamp", "version"],
        "api-request" => &[
            "id",
            "requestDigest",
            "shapeHash",
            "tail",
            "account",
            "base",
            "cacheControl",
            "echoWireToolInputs",
            "keep",
            "params",
            "querySource",
            "thread",
            "timestamp",
            "version",
        ],
        _ => return false,
    };
    if !row.as_object().is_some_and(|m| {
        m.keys().all(|key| {
            matches!(
                key.as_str(),
                "type" | "sessionId" | "agentId" | "isSidechain"
            ) || fields.contains(&key.as_str())
        })
    }) {
        return false;
    }
    match kind {
        "api-request-route" => {
            row.get("provider").is_none_or(named)
                && row
                    .get("credential")
                    .is_none_or(|v| v.is_null() || v.is_string())
        }
        "api-request-blob" => {
            let msg = &row["message"];
            let system = msg["role"] == "system";
            if !(system || msg["role"] == "user" || msg["role"] == "assistant")
                || !only(msg, &["role", "content", "output_config"])
                || msg
                    .get("output_config")
                    .is_some_and(|v| !system || !v.is_object())
            {
                return false;
            }
            hash_field(&row["hash"])
                && (msg["content"].is_string()
                    || msg["content"]
                        .as_array()
                        .is_some_and(|parts| system || !parts.is_empty()))
        }
        "api-request-shape" => {
            let shape = &row["shape"];
            stamped(row)
                && named(&row["version"])
                && only(shape, &["system", "tools"])
                && shape["system"].is_array()
                && shape.get("tools").is_none_or(Value::is_array)
                && hash_field(&row["shapeHash"])
        }
        "api-request" => {
            named(&row["id"])
                && named(&row["requestDigest"])
                && named(&row["shapeHash"])
                && row.get("timestamp").is_none_or(|_| stamped(row))
                && row.get("version").is_none_or(named)
                && row.get("keep").is_none_or(Value::is_u64)
                && row.get("base").is_none_or(named)
                && row.get("params").is_none_or(Value::is_object)
                && row.get("querySource").is_none_or(named)
                && row.get("cacheControl").is_none_or(Value::is_array)
                && row.get("thread").is_none_or(Value::is_object)
                && row.get("echoWireToolInputs").is_none_or(Value::is_boolean)
                && row["tail"].as_array().is_some_and(|v| v.iter().all(named))
        }
        _ => false,
    }
}

pub(super) fn call_key(part: &Value) -> Option<(Hash, Hash)> {
    if part["type"] != "tool_use"
        || !named(&part["id"])
        || !named(&part["name"])
        || !part["input"].is_object()
        || !only(part, &["type", "id", "name", "input", "caller"])
        || part
            .get("caller")
            .is_some_and(|c| c != &json!({"type":"direct"}))
    {
        return None;
    }
    Some((
        digest(&part["id"]),
        digest(&json!([part["name"], part["input"]])),
    ))
}

struct Call {
    line: String,
    input: Hash,
}

#[derive(Default)]
pub(super) struct Checks {
    starts: HashMap<Hash, Hash>,
    recorded: HashMap<Hash, Option<Call>>,
    rejected: HashSet<&'static str>,
}

impl Checks {
    pub(super) fn observe(&mut self, row: &Value, source: &store::SourceId, n: u64) {
        let (session, agent) = match source.id.split_once('@') {
            Some((stem, session)) => (session, stem.strip_prefix("agent-")),
            None => (source.id.as_str(), None),
        };
        let local = row["sessionId"] == session
            && row.get("forkedFrom").is_none()
            && row.get("isSidechain").is_none_or(|s| s == agent.is_some())
            && match agent {
                Some(id) => row["agentId"] == id,
                None => row.get("agentId").is_none(),
            };
        if let Some(kind) = KINDS.into_iter().find(|k| row["type"] == *k) {
            if !local || !self.candidate(kind, row) {
                self.rejected.insert(kind);
            }
            return;
        }
        if row["type"] != "assistant" || self.rejected.contains("call-started") {
            return;
        }
        let valid = local
            && row["message"]["role"] == "assistant"
            && row.get("isMeta").is_none_or(Value::is_boolean)
            && row.get("isCompactSummary").is_none_or(Value::is_boolean);
        for part in row["message"]["content"].as_array().into_iter().flatten() {
            let Some((id, input)) = call_key(part) else {
                continue;
            };
            if self.recorded.len() >= MAX_BLOCKS {
                self.rejected.insert("call-started");
                return;
            }
            let call = Call {
                line: format!("{source}.L{n}"),
                input,
            };
            self.recorded
                .entry(id)
                .and_modify(|v| *v = None)
                .or_insert(valid.then_some(call));
        }
    }

    fn candidate(&mut self, kind: &str, row: &Value) -> bool {
        match kind {
            "frame-link" => frame_link(row),
            "artifact-comment-monitor" => {
                only(row, &["type", "sessionId", "v", "artifacts"])
                    && row["v"] == 1
                    && row["artifacts"].as_object().is_some_and(|a| {
                        a.iter().all(|(id, artifact)| armed_artifact(id, artifact))
                    })
            }
            "call-started" => {
                if !only(
                    row,
                    &[
                        "type",
                        "sessionId",
                        "toolUseId",
                        "lastRowUuid",
                        "promptUuid",
                        "name",
                        "input",
                        "timestamp",
                    ],
                ) || !(matches!(
                    (row.get("lastRowUuid"), row.get("promptUuid")),
                    (None, None)
                ) || (named(&row["lastRowUuid"]) && named(&row["promptUuid"])))
                    || (row.get("timestamp").is_some() && !stamped(row))
                {
                    return false;
                }
                let call = json!({"type":"tool_use","id":row["toolUseId"],"name":row["name"],"input":row["input"]});
                let Some((id, hash)) = call_key(&call) else {
                    return false;
                };
                self.starts.len() < MAX_BLOCKS && self.starts.insert(id, hash).is_none()
            }
            _ => request(kind, row),
        }
    }

    pub(super) fn verified(
        mut self,
        found: &Found,
        hidden: &HashSet<String>,
    ) -> HashSet<&'static str> {
        let path = Path::new(&found.location);
        let stem = match found.id.id.split_once('@') {
            Some((stem, session))
                if stem
                    .strip_prefix("agent-")
                    .is_some_and(|id| !id.trim().is_empty())
                    && !session.trim().is_empty()
                    && !session.contains('@') =>
            {
                stem
            }
            Some(_) => return HashSet::new(),
            None => found.id.id.as_str(),
        };
        if stem.trim().is_empty()
            || crate::claude::id(path, stem).as_deref() != Some(found.id.id.as_str())
            || path.extension().is_none_or(|e| e != "jsonl")
            || path.file_stem().and_then(|s| s.to_str()) != Some(stem)
        {
            return HashSet::new();
        }
        for (id, input) in self.starts {
            let call = self.recorded.get(&id).and_then(Option::as_ref);
            if !call.is_some_and(|call| !hidden.contains(&call.line) && call.input == input) {
                self.rejected.insert("call-started");
                break;
            }
        }
        KINDS
            .into_iter()
            .filter(|k| !self.rejected.contains(k))
            .collect()
    }
}
