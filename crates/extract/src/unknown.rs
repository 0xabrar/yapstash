use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Default)]
pub struct Unknown(pub BTreeSet<String>);

impl Unknown {
    pub fn add(&mut self, kind: &[&Value]) {
        let is_name = |name: &&str| {
            (1..=64).contains(&name.len())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        };
        let names: Vec<_> = kind
            .iter()
            .enumerate()
            .filter(|(n, name)| *n == 0 || !name.is_null())
            .map(|(_, name)| name.as_str().filter(is_name).unwrap_or("(no name)"))
            .collect();
        self.0.insert(names.join("/"));
    }

    /// Both T3 Code and OpenCode have moved their chats to a newer table before, and left the old
    /// one behind. A chat in there looks finished while it goes on elsewhere.
    pub fn check_tables(&mut self, db: &Connection, newer: impl Fn(&str) -> bool) -> Result<()> {
        let mut tables =
            db.prepare_cached("SELECT name FROM sqlite_master WHERE type = 'table'")?;
        for table in tables.query_map([], |r| r.get::<_, String>(0))? {
            let table = table?;
            if newer(&table) {
                self.add(&[&table.into()]);
            }
        }
        Ok(())
    }

    pub fn check_content(&mut self, kind: &[&Value], content: &Value, left_out: &[&str]) {
        let Some(parts) = content.as_array() else {
            if !content.is_string() {
                self.add(kind);
            }
            return;
        };
        for part in parts {
            let name = part["type"].as_str().unwrap_or_default();
            let is_read = part["text"].is_string() && !name.contains("image");
            let is_left_out = left_out.contains(&name) || name.ends_with("_tool_result");
            if !is_read && !is_left_out && has_any_text(part) {
                self.add(&[kind, &[&part["type"]]].concat());
            }
        }
    }
}

pub fn has_any_text(value: &Value) -> bool {
    match value {
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(all) => all.iter().any(has_any_text),
        Value::Object(fields) => fields
            .iter()
            .any(|(key, value)| key != "type" && has_any_text(value)),
        _ => false,
    }
}

pub fn looks_like_prose(value: &Value) -> bool {
    match value {
        Value::String(text) => {
            let text = text.trim();
            text.contains(char::is_whitespace) || !text.is_ascii()
        }
        Value::Array(all) => all.iter().any(looks_like_prose),
        Value::Object(fields) => fields
            .iter()
            .any(|(key, value)| key != "cwd" && looks_like_prose(value)),
        _ => false,
    }
}

pub fn version<'a>(name: &'a str, before: &str) -> Option<(u32, &'a str)> {
    let rest = name.strip_prefix(before)?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    Some((rest[..digits].parse().ok()?, &rest[digits..]))
}
