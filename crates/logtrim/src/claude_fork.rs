use serde::{de, Deserialize, Deserializer};
use serde_json::value::RawValue;
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::{BufRead, BufReader, Read},
    os::unix::fs::FileExt,
    path::Path,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Origin {
    session_id: String,
    message_uuid: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hint {
    entrypoint: String,
    session_id: String,
    forked_from: Origin,
}

pub fn parent(path: &Path, own: &str) -> Option<String> {
    if path.extension()? != "jsonl" {
        return None;
    }
    let mut input = BufReader::new(File::open(path).ok()?).take(1 << 20);
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line).ok()? != 0 {
        if let Ok(hint) = serde_json::from_slice::<Hint>(&line) {
            let id = hint.forked_from.session_id;
            return (hint.entrypoint == "t3-code"
                && hint.session_id == own
                && id != own
                && !id.is_empty())
            .then_some(id);
        }
        if serde_json::from_slice::<serde_json::Value>(&line).ok()?["type"] != "custom-title" {
            break;
        }
        line.clear();
    }
    None
}

pub fn verified(copy: &Path, own: &str, original: &Path, parent: &str) -> bool {
    copy.parent() == original.parent()
        && own != parent
        && matches_copy(copy, own, original, parent).is_some()
}

fn matches_copy(copy: &Path, own: &str, original: &Path, parent: &str) -> Option<()> {
    let file = File::open(copy).ok()?;
    let last = file.metadata().ok()?.len().checked_sub(1)?;
    let mut byte = [0];
    file.read_exact_at(&mut byte, last).ok()?;
    if byte[0] != b'\n' {
        return None;
    }
    let mut copies = BufReader::new(file);
    let mut originals = BufReader::new(File::open(original).ok()?);
    let mut seen = HashSet::new();
    let mut previous = None;
    let (mut left, mut right) = (Vec::new(), Vec::new());
    while !copies.fill_buf().ok()?.is_empty() {
        let mut row = record(&mut copies, &mut left)?;
        let origin: Origin = serde_json::from_str(row.remove("forkedFrom")?).ok()?;
        let uuid: String = serde_json::from_str(row.remove("uuid")?).ok()?;
        let link: Option<String> = serde_json::from_str(row.remove("parentUuid")?).ok()?;
        if origin.session_id != parent
            || origin.message_uuid.is_empty()
            || row.get("entrypoint")? != &r#""t3-code""#
            || !matches!(
                *row.get("type")?,
                r#""user""# | r#""assistant""# | r#""attachment""# | r#""system""#
            )
            || link != previous
            || uuid.is_empty()
            || !seen.insert(uuid.clone())
            || serde_json::from_str::<String>(row.remove("sessionId")?).ok()? != own
        {
            return None;
        }
        previous = Some(uuid);
        let mut source = loop {
            let mut source = record(&mut originals, &mut right)?;
            if source
                .remove("uuid")
                .and_then(|v| serde_json::from_str::<String>(v).ok())
                .as_ref()
                == Some(&origin.message_uuid)
            {
                break source;
            }
        };
        if serde_json::from_str::<String>(source.remove("sessionId")?).ok()? != parent {
            return None;
        }
        source.remove("parentUuid");
        for key in ["turnAttributionKey", "sourceToolAssistantUUID"] {
            if !row.contains_key(key) {
                source.remove(key);
            }
        }
        if !source.contains_key("requestSessionId")
            && row
                .get("requestSessionId")
                .is_some_and(|v| serde_json::from_str::<String>(v).ok().as_deref() == Some(parent))
        {
            row.remove("requestSessionId");
        }
        if row != source {
            return None;
        }
    }
    previous.map(|_| ())
}

fn record<'a>(
    reader: &mut impl BufRead,
    buf: &'a mut Vec<u8>,
) -> Option<BTreeMap<String, &'a str>> {
    buf.clear();
    reader.take(16 << 20).read_until(b'\n', buf).ok()?;
    if buf.last() != Some(&b'\n') {
        return None;
    }
    struct Fields;
    impl<'a> de::Visitor<'a> for Fields {
        type Value = BTreeMap<String, &'a str>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a Claude log record")
        }

        fn visit_map<M: de::MapAccess<'a>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut fields = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, &RawValue>()? {
                if fields.insert(key, value.get()).is_some() {
                    return Err(de::Error::custom("duplicate field"));
                }
            }
            Ok(fields)
        }
    }
    let mut json = serde_json::Deserializer::from_slice(buf);
    let fields = json.deserialize_map(Fields).ok()?;
    json.end().ok()?;
    Some(fields)
}
