use store::EntryKind;

pub(crate) fn identity(source: &str, id: &str, call: bool, kind: EntryKind) -> Option<String> {
    if id.trim().is_empty()
        || !source
            .split_once(':')
            .is_some_and(|(_, session)| !session.trim().is_empty())
    {
        return None;
    }
    Some(serde_json::json!([source, id, call, kind.as_str()]).to_string())
}
