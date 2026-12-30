use super::{
    tests::{read, user},
    *,
};
use serde_json::json;
use std::fs;

const PARENT: &str = "12345678-1234-4567-8123-123456789abc";
const HEADER: &str = r#"{"parentUuid":"12345678-1234-4567-8123-123456789abc","isSidechain":false,"promptId":"eeeeeeee-1234-4567-8123-123456789abc","type":"user","message":{"role":"user","content":[{""#;

fn rows() -> [String; 4] {
    let call = json!({"type":"assistant","sessionId":"story","uuid":PARENT,
        "message":{"role":"assistant","content":[{"type":"tool_use","id":"pick","name":"Bash","input":{"command":"echo pear"}}]}});
    let shape = format!(
        r#"{{"type":"api-request-shape","sessionId":"story","timestamp":"2026-01-01T00:00:00Z","version":"1","shapeHash":"{}","shape":{{"system":[{{"type":"text","text":"orchard"}}]}}}}"#,
        "a".repeat(64)
    );
    let fragment = shape.split_once("ard").unwrap().0.replace("01T", "02T");
    let result = json!({"type":"user","sessionId":"story","parentUuid":PARENT,"sourceToolAssistantUUID":PARENT,
        "promptId":"bbbbbbbb-1234-4567-8123-123456789abc",
        "message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"pick","content":"pear"}]}});
    [
        call.to_string(),
        shape,
        format!("{HEADER}{fragment}"),
        result.to_string(),
    ]
}

fn call(session: &str, id: &str) -> (SourceId, String) {
    (SourceId::new(App::Claude, session), id.to_owned())
}

fn in_t3() -> Vec<(SourceId, String)> {
    vec![call("story", "pick")]
}

fn accepts(rows: &[&str]) -> Result<bool> {
    let (_home, found, reading) = read(&(rows.join("\n") + "\n"))?;
    verified_claude_repeat(&found, &reading, &reading.read_up_to, &in_t3())
}

#[test]
fn replay_binds_the_empty_header_to_a_known_system_request_by_id() -> Result<()> {
    let [call, shape, cut, result] = rows();
    assert!(accepts(&[&call, &shape, &cut, &result, &shape])?);
    let other = user(json!([{"type":"text","text":"Look here","extra":true}]));
    assert!(accepts(&[other.trim(), &call, &cut, &result, &shape])?);
    assert!(!accepts(&[&call, &cut, &result])?);
    assert!(!accepts(&[
        &call,
        &format!(" {shape}"),
        &cut.replace(HEADER, &format!("{HEADER} ")),
        &result
    ])?);
    let reordered = serde_json::from_str::<Value>(&shape)?.to_string();
    assert!(accepts(&[&call, &reordered, &cut, &result])?);
    assert!(accepts(&[
        &call,
        &shape,
        &cut.replace("orch", "new instructions"),
        &result
    ])?);
    for bad in [
        cut.replace(HEADER, &format!("{HEADER}words")),
        cut.replace("eeeeeeee", "invalid"),
        cut.replace("false", "true"),
        cut.replace("story", "other"),
        cut.replace(&"a".repeat(64), &"b".repeat(64)),
        cut.replace("orch", r#"orch","message":"keep me"#),
        cut.replace("orch", r#"orch"}],"messages":[{"text":"keep me"#),
        cut.replace(
            "orch",
            r#"orch"}]}}{"type":"user","message":{"text":"keep me"#,
        ),
        cut.replace("02T", "99T"),
        cut.replace("02T", "02T99"),
        cut.replace(r#""version":"1""#, r#""version":"1","version":"1""#),
        cut.replace("orch", r#"orchard"]}}"#),
        cut.split_once(r#""system""#).unwrap().0.to_owned(),
    ] {
        assert!(!accepts(&[&call, &shape, &bad, &result])?, "{bad}");
    }
    Ok(())
}

#[test]
fn replay_requires_a_unique_call_before_and_result_after() -> Result<()> {
    let [call, shape, cut, result] = rows();
    assert!(!accepts(&[&shape, &cut, &call, &result])?);
    assert!(!accepts(&[&call, &shape, &result, &cut])?);
    assert!(!accepts(&[&call, &shape, &cut, &result, &result])?);
    assert!(!accepts(&[&call, &call, &shape, &cut, &result])?);
    assert!(!accepts(&[
        &call,
        &shape,
        &cut,
        &result,
        &call.replace(PARENT, "other")
    ])?);
    for bad in [
        result.replace("pick", "other"),
        result.replace("sourceToolAssistantUUID", "other"),
        result.replace("parentUuid", "other"),
        result.replace("story", "other"),
        result.replace(
            r#""content":["#,
            r#""content":[{"type":"text","text":"keep me"},"#,
        ),
        result.replace(
            r#""content":"pear""#,
            r#""content":"pear","text":"keep me""#,
        ),
    ] {
        assert!(!accepts(&[&call, &shape, &cut, &bad])?, "{bad}");
    }
    Ok(())
}

#[test]
fn replay_binds_the_saved_marker_and_the_t3_call_to_the_exact_tool() -> Result<()> {
    let log = rows().join("\n") + "\n";
    let (_home, found, reading) = read(&log)?;
    let accepts = |current: &Reading, ran: &[(SourceId, String)]| {
        verified_claude_repeat(&found, current, &reading.read_up_to, ran)
    };
    assert!(accepts(&reading, &in_t3())?);
    assert!(!accepts(&reading, &[])?);
    assert!(!accepts(&reading, &[in_t3(), in_t3()].concat())?);
    for (session, id) in [("other", "pick"), ("story", "other")] {
        assert!(!accepts(&reading, &[call(session, id)])?, "{session} {id}");
    }
    let mut moved = reading.clone();
    moved.entries[0].reference.push('2');
    assert!(!accepts(&moved, &in_t3())?);
    let mut doubled = reading.clone();
    doubled.entries.push(reading.entries[0].clone());
    assert!(!accepts(&doubled, &in_t3())?);
    fs::write(&found.location, log.replace("pear", "plum"))?;
    assert!(!accepts(&reading, &in_t3())?);
    Ok(())
}
