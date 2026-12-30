use crate::{logs, record, unique::Unique, Found, Reading, CUT_OFF, DAMAGED};
use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader, Read, Seek},
    path::Path,
};
use store::{App, ChatKind, Entry, EntryKind, SourceId, Who};

#[path = "claude_replay.rs"]
mod replay;

const MAX_LINE: u64 = 8 << 20;
const MAX_EVIDENCE: usize = 16_384;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Blob {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "sessionId")]
    session: String,
    hash: String,
    message: Message,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    role: String,
    content: Vec<Block>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Block {
    Text {
        text: String,
    },
    ToolResult {
        tool_use_id: String,
        content: Value,
        #[serde(default, deserialize_with = "present_bool")]
        is_error: Option<bool>,
    },
}

fn present_bool<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    bool::deserialize(d).map(Some)
}

type Hash = [u8; 32];

#[derive(Hash, Eq, PartialEq)]
enum Key {
    Text(Hash),
    Tool(Hash),
}

#[derive(PartialEq)]
enum Evidence {
    Text,
    Tool(Hash, Option<bool>),
    Unusable,
}

impl Block {
    fn evidence(&self) -> Option<(Key, Evidence)> {
        match self {
            Self::Text { text } if !text.trim().is_empty() => {
                Some((Key::Text(Sha256::digest(text).into()), Evidence::Text))
            }
            Self::ToolResult {
                tool_use_id,
                content,
                is_error,
            } if !tool_use_id.trim().is_empty() && crate::claude_records::tool_result(content) => {
                Some((
                    Key::Tool(Sha256::digest(tool_use_id).into()),
                    Evidence::Tool(Sha256::digest(content.to_string()).into(), *is_error),
                ))
            }
            _ => None,
        }
    }
}

type Index = HashMap<Key, Evidence>;

fn ordinary(mut row: Value, visible: Option<&Entry>, index: &mut Index, before_cut: bool) -> bool {
    let meta = row["isMeta"] == true;
    let recap = row["isCompactSummary"] == true;
    if row.get("isMeta").is_some_and(|v| !v.is_boolean())
        || row.get("isCompactSummary").is_some_and(|v| !v.is_boolean())
        || (recap && (meta || row["message"]["role"] != "user"))
        || row["message"].get("role").is_some_and(|v| v != "user")
    {
        return false;
    }
    let Some(message) = row["message"].as_object_mut() else {
        return false;
    };
    if message
        .keys()
        .any(|k| !matches!(k.as_str(), "role" | "content"))
    {
        return false;
    }
    let blocks = match message.remove("content") {
        Some(Value::String(text)) => vec![Block::Text { text }],
        Some(parts @ Value::Array(_)) => {
            let Ok(blocks) = serde_json::from_value::<Vec<Block>>(parts) else {
                return false;
            };
            blocks
        }
        _ => return false,
    };
    if recap {
        let ([Block::Text { text }], Some(entry)) = (blocks.as_slice(), visible) else {
            return false;
        };
        if entry.who != Who::Injected || entry.text != *text || text.contains(store::redact::GONE) {
            return false;
        }
    }
    for block in &blocks {
        let Some((key, mut evidence)) = block.evidence() else {
            return false;
        };
        let usable = match block {
            Block::ToolResult { .. } => !meta,
            Block::Text { text } if meta => blocks.len() == 1 && record::boilerplate(text),
            Block::Text { text } => {
                blocks.len() == 1
                    && visible.is_some_and(|entry| entry.who == Who::Human && entry.text == *text)
            }
        };
        if !before_cut || !usable {
            evidence = Evidence::Unusable;
        }
        index
            .entry(key)
            .and_modify(|v| *v = Evidence::Unusable)
            .or_insert(evidence);
        if index.len() > MAX_EVIDENCE {
            return false;
        }
    }
    true
}

fn retry(raw: &[u8], fragment: &[u8], mut row: Value, session: &str) -> Option<Blob> {
    row["message"].sort_all_objects();
    let digest = Sha256::digest(serde_json::to_vec(&row["message"]).ok()?);
    let blob: Blob = serde_json::from_value(row).ok()?;
    if blob.kind != "api-request-blob"
        || blob.session != session
        || blob.hash != format!("{digest:x}")
        || blob.message.role != "user"
        || blob.message.content.is_empty()
        || blob.message.content.len() > MAX_EVIDENCE
    {
        return None;
    }
    let start = raw.iter().position(|&b| b == b'{')? + 1;
    let message = start + raw[start..].iter().position(|&b| b == b'{')?;
    let partial = fragment.get(message..)?;
    let mut stream =
        serde_json::Deserializer::from_slice(&raw[message..]).into_iter::<serde::de::IgnoredAny>();
    stream.next()?.ok()?;
    if partial.is_empty()
        || partial.len() >= stream.byte_offset()
        || raw[message + stream.byte_offset()..].trim_ascii() != b"}"
    {
        return None;
    }
    Some(blob)
}

/// Recheck the physical bytes and account for the entire damaged line.
/// `ran` has the calls that the T3 threads of the same chat have too.
pub fn verified_claude_repeat(
    found: &Found,
    reading: &Reading,
    checkpoint: &str,
    ran: &[(SourceId, String)],
) -> Result<bool> {
    let path = Path::new(&found.location);
    let session = found.id.id.as_str();
    if found.id.store != App::Claude
        || session.is_empty()
        || session.contains(['@', '{'])
        || path.extension().is_none_or(|ext| ext != "jsonl")
        || path.file_stem().and_then(|s| s.to_str()) != Some(session)
        || reading.unknown.contains("api-request-blob")
        || !reading.at_checkpoint(checkpoint)
        || !reading.whole
        || reading.about.kind != ChatKind::Main
        || reading.split_from.is_some()
        || !reading.superseded.is_empty()
        || reading.places.iter().any(|p| p.copy_of.is_some())
    {
        return Ok(false);
    }
    let mut losses = reading.entries.iter().filter(|e| {
        e.text == DAMAGED || (e.text.starts_with(CUT_OFF) && !e.reference.ends_with("T0"))
    });
    let Some(marker) = losses.next() else {
        return Ok(false);
    };
    if losses.next().is_some()
        || marker.text != DAMAGED
        || marker.who != Who::Injected
        || marker.kind != EntryKind::Message
        || marker.copied_from.is_some()
    {
        return Ok(false);
    }

    let cuts: HashMap<_, _> = reading
        .entries
        .iter()
        .filter(|e| e.text.starts_with(CUT_OFF) && e.reference.ends_with("T0"))
        .map(|e| (e.reference.as_str(), e))
        .collect();
    let mut visible = HashMap::new();
    for entry in reading.entries.iter().filter(|e| {
        matches!(e.who, Who::Human | Who::Injected) && e.kind == EntryKind::Message && !e.queued
    }) {
        if entry.copied_from.is_some()
            || !entry.same_as.is_empty()
            || visible.len() >= MAX_EVIDENCE
            || visible.insert(entry.reference.as_str(), entry).is_some()
        {
            return Ok(false);
        }
    }

    let mut input = BufReader::new(File::open(path)?);
    let mut line = Vec::new();
    for n in 1..=reading.lines.unwrap_or_default() {
        if marker.reference == format!("{}.L{n}", found.id) {
            input.by_ref().take(MAX_LINE).read_until(b'\n', &mut line)?;
            break;
        }
        if input.by_ref().take(MAX_LINE).skip_until(b'\n')? == 0 {
            return Ok(false);
        }
    }
    let Some(raw) = line.strip_suffix(b"\n") else {
        return Ok(false);
    };
    let mut replay = replay::Replay::parse(raw, found, ran);
    if replay.is_some() && !cuts.is_empty() {
        return Ok(false);
    }
    input.rewind()?;
    let mut digest = Sha256::new();
    let mut index = Index::new();
    enum Repeat {
        Before,
        Cut(Vec<u8>),
        Complete(Blob),
        Replay,
    }
    let mut repeat = Repeat::Before;
    let mut hashes = Vec::new();
    let mut number = 0;
    loop {
        line.clear();
        if input.by_ref().take(MAX_LINE).read_until(b'\n', &mut line)? == 0 {
            break;
        }
        digest.update(&line);
        number += 1;
        let Some(raw) = line.strip_suffix(b"\n") else {
            return Ok(false);
        };
        let reference = format!("{}.L{number}", found.id);
        if marker.reference == reference {
            if let Some(proof) = &replay {
                if !proof.at_cut(raw) {
                    return Ok(false);
                }
                repeat = Repeat::Replay;
                continue;
            }
            if raw.len() <= logs::LONGEST_HALF
                || !serde_json::from_slice::<Value>(raw).is_err_and(|e| e.is_eof())
            {
                return Ok(false);
            }
            repeat = Repeat::Cut(raw.to_vec());
            continue;
        }
        let raw = if let Some(entry) = cuts.get(format!("{reference}T0").as_str()) {
            let Some(suffix) = crate::claude_records::after_cut(raw, entry) else {
                return Ok(false);
            };
            suffix
        } else {
            raw
        };
        let Ok(Unique(row)) = serde_json::from_slice(raw) else {
            return Ok(false);
        };
        if row.get("sessionId").is_some_and(|v| v != session)
            || row.get("forkedFrom").is_some()
            || row.get("isSidechain").is_some_and(|v| v != false)
        {
            return Ok(false);
        }
        let Some(kind) = row["type"].as_str() else {
            return Ok(false);
        };
        if let Some(proof) = &mut replay {
            if proof
                .observe(&row, matches!(repeat, Repeat::Before))
                .is_none()
            {
                return Ok(false);
            }
            continue;
        }
        if kind == "api-request-blob" {
            let Some(hash) = row["hash"].as_str().filter(|hash| hash.len() == 64) else {
                return Ok(false);
            };
            if hashes.len() >= MAX_EVIDENCE {
                return Ok(false);
            }
            hashes.push(hash.to_owned());
            if let Repeat::Cut(prefix) = &repeat {
                if raw.starts_with(prefix) {
                    let Some(blob) = retry(raw, prefix, row, session) else {
                        return Ok(false);
                    };
                    repeat = Repeat::Complete(blob);
                    continue;
                }
            }
            continue;
        }
        if kind == "user"
            && (row["sessionId"] != session
                || !ordinary(
                    row,
                    visible.get(reference.as_str()).copied(),
                    &mut index,
                    matches!(repeat, Repeat::Before),
                ))
        {
            return Ok(false);
        }
    }
    if reading.lines != Some(number)
        || !logs::matches_complete_log(
            &reading.read_up_to,
            number,
            &format!("{:x}", digest.finalize()),
        )
    {
        return Ok(false);
    }
    if let Some(proof) = replay {
        return Ok(matches!(repeat, Repeat::Replay) && proof.complete());
    }
    let Repeat::Complete(blob) = repeat else {
        return Ok(false);
    };
    Ok(hashes.iter().filter(|h| **h == blob.hash).count() == 1
        && blob.message.content.iter().all(|block| {
            block
                .evidence()
                .is_some_and(|(key, value)| index.remove(&key) == Some(value))
        }))
}

#[cfg(test)]
#[path = "claude_replay_tests.rs"]
mod replay_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    pub(super) fn read(log: &str) -> Result<(tempfile::TempDir, Found, Reading)> {
        let home = tempfile::tempdir()?;
        let folder = home.path().join(".claude/projects/fiction");
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("story.jsonl"), log)?;
        let claude = crate::claude::open(home.path())?.unwrap();
        let found = claude.list()?.pop().unwrap();
        let reading = claude.read_for_check(&found, None)?;
        Ok((home, found, reading))
    }

    fn verify(log: &str) -> Result<bool> {
        let (_home, found, reading) = read(log)?;
        verified_claude_repeat(&found, &reading, &reading.read_up_to, &[])
    }

    fn blob(blocks: Value) -> String {
        let message = json!({"role":"user","content":blocks});
        let hash = Sha256::digest(message.to_string());
        format!(
            r#"{{"type":"api-request-blob","sessionId":"story","hash":"{hash:x}","message":{{"role":"user","content":{blocks}}}}}"#
        )
    }

    fn pair(full: &str) -> String {
        format!("{}\n{full}\n", &full[..66_000])
    }

    pub(super) fn user(content: Value) -> String {
        format!(
            "{}\n",
            json!({"type":"user","sessionId":"story","message":{"role":"user","content":content}})
        )
    }

    fn result() -> Value {
        json!({"type":"tool_result","tool_use_id":"call-a","content":"z".repeat(70_000),"is_error":false})
    }

    #[test]
    fn a_complete_retry_can_follow_a_separately_saved_cut_and_a_list_result() -> Result<()> {
        let result = json!({"type":"tool_result","tool_use_id":"call-a","content":[{"type":"text","text":"z".repeat(70_000)}]});
        let tool = user(json!([result]));
        let cut = "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"cut";
        let route = json!({"type":"api-request-route","sessionId":"story"});
        let retry = pair(&blob(json!([result])));
        let full = format!("{tool}{cut}{route}\n{retry}");
        assert!(verify(&full)?);
        assert!(!verify(&full.replacen("zz", "zy", 1))?);
        assert!(!verify(
            &full.replace("api-request-route", "api-request-blob")
        )?);
        let orphan =
            json!({"role":"assistant","content":[{"type":"text","text":"A unique reply"}]});
        let row = json!({"type":"api-request-blob","sessionId":"story","message":orphan,"hash":format!("{:x}",Sha256::digest(orphan.to_string()))});
        assert!(verify(&format!("{full}{row}\n"))?);
        Ok(())
    }

    #[test]
    fn an_oversized_retry_does_not_bypass_the_recovery_limit() -> Result<()> {
        let mut block = result();
        block["content"] = Value::String("z".repeat(MAX_LINE as usize));
        let parts = json!([block]);
        assert!(!verify(&format!(
            "{}{}",
            user(parts.clone()),
            pair(&blob(parts))
        ))?);
        Ok(())
    }

    #[test]
    fn accounts_for_each_block_once() -> Result<()> {
        let reminder = "<system-reminder>Read the story</system-reminder>";
        let prompt = "Write the next chapter";
        let meta = user(json!(reminder)).replacen('{', r#"{"isMeta":true,"#, 1);
        let tool = user(json!([result()]));
        let human = user(json!(prompt));
        let retry = pair(&blob(
            json!([result(),{"type":"text","text":reminder},{"type":"text","text":prompt}]),
        ));
        assert!(verify(&format!("{tool}{human}{meta}{retry}"))?);
        for bad in [
            human.replace(prompt, "Write the next chapter twice"),
            human.replace("story", "another"),
            human.replacen('{', r#"{"forkedFrom":{},"#, 1),
            human.replacen('{', r#"{"isSidechain":true,"#, 1),
            human.repeat(2),
            String::new(),
        ] {
            assert!(!verify(&format!("{tool}{bad}{meta}{retry}"))?);
        }
        assert!(!verify(&format!("{tool}{human}{retry}"))?);
        assert!(!verify(&format!(
            "{tool}{human}{}{retry}",
            meta.replace("true", "false")
        ))?);
        Ok(())
    }

    #[test]
    fn exact_result_including_error_state_and_id() -> Result<()> {
        let tool = user(json!([result()]));
        let retry = pair(&blob(json!([result()])));
        assert!(verify(&format!("{tool}{retry}"))?);
        assert!(!verify(&format!("{retry}{tool}"))?);
        assert!(!verify(&format!("{tool}{retry}{tool}"))?);
        let mut annotated = result();
        annotated["content"] = json!(format!(
            "{}\n<system-reminder>Budget</system-reminder>",
            "z".repeat(70_000)
        ));
        let annotated_retry = pair(&blob(json!([annotated])));
        assert!(!verify(&format!("{tool}{annotated_retry}"))?);
        for bad in [
            tool.replace("call-a", "call-b"),
            tool.replace("false", "true"),
            tool.replace("false", "null"),
            tool.replace(r#""is_error":false,"#, ""),
            tool.replacen("zz", "zy", 1),
            tool.replacen("call-a", r#"other","tool_use_id":"call-a"#, 1),
            tool.repeat(2),
        ] {
            assert!(!verify(&format!("{bad}{retry}"))?);
        }
        assert!(!verify(&format!(
            "{tool}{}",
            pair(&blob(json!([result(), result()])))
        ))?);
        Ok(())
    }

    #[test]
    fn rejects_extra_damage_and_invalid_envelopes() -> Result<()> {
        let tool = user(json!([result()]));
        let full = blob(json!([result()]));
        let retry = pair(&full);
        let hash = full
            .split(r#""hash":""#)
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        for bad in [
            pair(&full.replace(hash, "")),
            pair(&full.replace(hash, &"0".repeat(64))),
            pair(&full.replace(hash, &hash.to_uppercase())),
            pair(&full.replace("story", "elsewhere")),
            pair(&full.replacen('{', r#"{"other":false,"#, 1)),
            pair(&full.replacen('{', r#"{"type":"api-request-blob","#, 1)),
            pair(&full.replace(r#""role":"user""#, r#""role":"user","role":"user""#)),
            pair(&full.replace(
                r#""is_error":false"#,
                r#""is_error":false,"is_error":false"#,
            )),
            pair(&blob(json!([result(), {"type":"image"}]))),
            pair(&blob(
                json!([{"type":"tool_result","tool_use_id":"call-a","content":"z".repeat(70_000),"is_error":false,"extra":true}]),
            )),
            pair(&blob(
                json!([result(), {"type":"text","text":"missing","extra":true}]),
            )),
            retry.replacen("zz", "az", 1),
            retry.trim_end().to_string(),
            format!("{retry}{full}\n"),
            format!("{full}\n{retry}"),
            format!("{retry}broken\n"),
            format!("{}\n{full}\n", &full[..full.len() - 1]),
            format!("{}\n{full}\n", &full[..65536]),
        ] {
            assert!(!verify(&format!("{tool}{bad}"))?);
        }
        Ok(())
    }

    #[test]
    fn only_the_interrupted_request_must_have_one_complete_copy() -> Result<()> {
        let prompt = "Keep the blue kite.";
        let original = user(json!(prompt)) + &user(json!([result()]));
        let other = blob(json!([{"type":"text","text":prompt}]));
        let mut compact: Value = serde_json::from_str(&other)?;
        compact["message"]["content"] = json!(prompt);
        let link = json!({"type":"api-request","sessionId":"story","id":"req",
            "requestDigest":"digest","shapeHash":"shape","tail":[compact["hash"]]});
        let full = blob(json!([result()]));
        let retry = pair(&full);
        let log = format!("{original}{other}\n{retry}{other}\n{compact}\n{link}\n");
        assert!(verify(&log)?);
        assert!(verify(&log.replace(&format!("{link}\n"), ""))?);
        for other_request in [
            compact.to_string().replace("blue", "pink"),
            compact.to_string().replace("user", "assistant"),
        ] {
            assert!(verify(&log.replace(&compact.to_string(), &other_request))?);
        }
        let foreign = compact.to_string().replace("story", "elsewhere");
        assert!(!verify(&log.replace(&compact.to_string(), &foreign))?);
        assert!(!verify(&format!("{original}{full}\n{other}\n{retry}"))?);
        assert!(!verify(&format!("{log}{full}\n"))?);
        Ok(())
    }

    #[test]
    fn a_recap_needs_its_own_exact_readable_entry() -> Result<()> {
        let recap = user(json!([{"type":"text","text":"The red kite flew."}])).replacen(
            '{',
            r#"{"isCompactSummary":true,"#,
            1,
        );
        let tool = user(json!([result()]));
        let retry = pair(&blob(json!([result()])));
        let log = format!("{recap}{tool}{retry}");
        let (_home, found, reading) = read(&log)?;
        let saved = reading.read_up_to.clone();
        assert!(verified_claude_repeat(&found, &reading, &saved, &[])?);
        let mut changed = reading.clone();
        changed.entries.remove(0);
        assert!(!verified_claude_repeat(&found, &changed, &saved, &[])?);
        let mut changed = reading;
        changed.entries[0].reference.push('0');
        assert!(!verified_claude_repeat(&found, &changed, &saved, &[])?);
        changed.entries[0].reference.pop();
        changed.entries[0].text = "The red kite fell.".into();
        assert!(!verified_claude_repeat(&found, &changed, &saved, &[])?);
        let (_other_home, other, changed) = read(&log.replace("red", "tan"))?;
        assert!(!verified_claude_repeat(&other, &changed, &saved, &[])?);
        assert!(!verify(&log.replace("red", "[redacted]"))?);
        assert!(!verify(&log.replace("true", "null"))?);
        let mixed = user(json!([{"type":"text","text":"The red kite flew."},result()])).replacen(
            '{',
            r#"{"isCompactSummary":true,"#,
            1,
        );
        assert!(!verify(&format!("{mixed}{tool}{retry}"))?);
        Ok(())
    }

    #[test]
    fn binds_visible_text_marker_and_checkpoint_to_the_same_file() -> Result<()> {
        let text = "a".repeat(70_000);
        let log = user(json!(text)).replacen('{', r#"{"uuid":"first","#, 1)
            + &pair(&blob(json!([{"type":"text","text":text}])));
        let (_home, found, mut reading) = read(&log)?;
        assert!(verified_claude_repeat(
            &found,
            &reading,
            &reading.read_up_to,
            &[]
        )?);
        reading.whole = false;
        assert!(!verified_claude_repeat(
            &found,
            &reading,
            &reading.read_up_to,
            &[]
        )?);
        reading.whole = true;
        reading.lines = Some(4);
        assert!(!verified_claude_repeat(
            &found,
            &reading,
            &reading.read_up_to,
            &[]
        )?);
        reading.lines = Some(3);
        for i in [0, 1] {
            reading.entries[i].reference.push('0');
            assert!(!verified_claude_repeat(
                &found,
                &reading,
                &reading.read_up_to,
                &[]
            )?);
            reading.entries[i].reference.pop();
        }
        reading.entries[0].text = "[redacted]".into();
        assert!(!verified_claude_repeat(
            &found,
            &reading,
            &reading.read_up_to,
            &[]
        )?);
        reading.entries[0].text = text;
        reading.entries.push(reading.entries[0].clone());
        assert!(!verified_claude_repeat(
            &found,
            &reading,
            &reading.read_up_to,
            &[]
        )?);
        reading.entries.pop();
        assert!(verified_claude_repeat(
            &found,
            &reading,
            &reading.read_up_to,
            &[]
        )?);
        fs::write(&found.location, log.replacen("first", "other", 1))?;
        assert!(!verified_claude_repeat(
            &found,
            &reading,
            &reading.read_up_to,
            &[]
        )?);
        Ok(())
    }
}
