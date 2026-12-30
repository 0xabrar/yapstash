use anyhow::Result;
use extract::Reading;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;

fn read(rows: &[Value]) -> Result<Reading> {
    read_at(rows, false)
}

fn read_at(rows: &[Value], agent: bool) -> Result<Reading> {
    let log = rows
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    read_log(&log, agent)
}

fn read_log(log: &str, agent: bool) -> Result<Reading> {
    let dir = tempfile::tempdir()?;
    let folder = dir.path().join(".claude/projects/test");
    let folder = if agent {
        folder.join("story/subagents/workflows/blue")
    } else {
        folder
    };
    fs::create_dir_all(&folder)?;
    fs::write(
        folder.join(if agent {
            "agent-green.jsonl"
        } else {
            "story.jsonl"
        }),
        log,
    )?;
    let stores = extract::open(dir.path())?;
    let claude = stores
        .iter()
        .find(|s| s.store() == store::App::Claude)
        .unwrap();
    let found = claude.list()?.pop().unwrap();
    claude.read_for_check(&found, None)
}

fn hash(v: &Value) -> String {
    format!("{:x}", Sha256::digest(v.to_string()))
}

fn examples() -> Vec<Value> {
    let text = "Keep this balloon";
    let message = json!({"role":"user","content":[{"type":"text","text":text}]});
    let shape = json!({"system":[{"type":"text","text":"Toy instructions"}],"tools":[]});
    let input = json!({"command":"echo invented"});
    vec![
        json!({"type":"user","sessionId":"story","uuid":"u","message":{"role":"user","content":text}}),
        json!({"type":"api-request-blob","sessionId":"story","hash":hash(&message),"message":message}),
        json!({"type":"api-request-shape","sessionId":"story","version":"2.1.354","timestamp":"2026-01-02T00:00:00Z","shapeHash":hash(&shape),"shape":shape}),
        json!({"type":"attachment","sessionId":"story","attachment":{"type":"prompt_snapshot","systemPrompt":["Toy instructions"],"tools":[]}}),
        json!({"type":"call-started","sessionId":"story","toolUseId":"t","name":"Bash","input":input}),
        json!({"type":"assistant","sessionId":"story","uuid":"a","message":{"role":"assistant","content":[{"type":"tool_use","id":"t","name":"Bash","input":input}]}}),
        json!({"type":"frame-link","sessionId":"story","timestamp":"2026-01-02T00:00:00Z","artifactCount":4}),
        json!({"type":"artifact-comment-monitor","sessionId":"story","v":1,"artifacts":{}}),
    ]
}

#[test]
fn proven_records_add_no_turns_or_warnings() -> Result<()> {
    let rows = examples();
    let reading = read(&rows)?;
    assert!(reading.unknown.is_empty(), "{:?}", reading.unknown);
    let said: Vec<_> = reading.entries.iter().map(|e| &e.text[..]).collect();
    assert_eq!(said, ["Keep this balloon"]);
    assert!(!reading.read_up_to.contains("Toy instructions"));
    Ok(())
}

#[test]
fn unresolved_records_hold_even_one_word_and_never_mask_another_record() -> Result<()> {
    for index in [1, 2, 4, 6, 7] {
        for key in ["sessionId", "comment"] {
            let mut rows = examples();
            let mut other = rows[index].clone();
            other[key] = json!("unique");
            rows.push(other);
            assert!(
                read(&rows)?
                    .unknown
                    .contains(rows[index]["type"].as_str().unwrap()),
                "{index} {key}"
            );
        }
    }
    for (index, path, value) in [
        (1, "/hash", json!("stale")),
        (
            5,
            "/message/content/0/input",
            json!({"command":"echo changed"}),
        ),
        (5, "/message/content/0/id", json!("other")),
        (6, "/artifactCount", json!("one")),
        (7, "/artifacts", json!({"note":"one"})),
    ] {
        let mut rows = examples();
        *rows[index].pointer_mut(path).unwrap() = value;
        assert!(!read(&rows)?.unknown.is_empty(), "{index} {path}");
    }
    for index in [4, 5] {
        let mut rows = examples();
        rows.push(rows[index].clone());
        assert!(!read(&rows)?.unknown.is_empty(), "{index}");
    }
    Ok(())
}

fn requests() -> Vec<Value> {
    let msg = json!({"role":"assistant","content":[{"type":"text","text":"Only in the outgoing request"}]});
    let shape = json!({"system":[{"type":"text","text":"Unrecorded instructions"}],"tools":[]});
    vec![
        json!({"type":"api-request-blob","sessionId":"story","hash":hash(&msg),"message":msg}),
        json!({"type":"api-request-shape","sessionId":"story","version":"test","timestamp":"2026-01-02T00:00:00Z","shapeHash":hash(&shape),"shape":shape}),
        json!({"type":"api-request","sessionId":"story","shapeHash":hash(&shape),"tail":[hash(&msg)],"id":"req","requestDigest":"digest"}),
        json!({"type":"api-request-route","sessionId":"story"}),
        json!({"type":"api-request-route","sessionId":"story","provider":"test","credential":null}),
    ]
}

#[test]
fn outbound_requests_need_the_right_log_but_no_transcript_match() -> Result<()> {
    for agent in [false, true] {
        for mut row in requests() {
            if agent {
                row["agentId"] = json!("green");
            }
            let check = |row: &Value| read_at(std::slice::from_ref(row), agent);
            assert!(check(&row)?.unknown.is_empty());
            row["isSidechain"] = json!(agent);
            let good = check(&row)?;
            assert!(good.unknown.is_empty() && good.entries.is_empty());
            for (field, value) in [
                ("sessionId", json!("other")),
                ("agentId", json!("red")),
                ("forkedFrom", Value::Null),
                ("isSidechain", json!(!agent)),
                ("comment", json!("unrecognized words")),
            ] {
                let mut bad = row.clone();
                bad[field] = value;
                assert!(!check(&bad)?.unknown.is_empty(), "{bad}");
            }
            if agent {
                row.as_object_mut().unwrap().remove("agentId");
                assert!(!check(&row)?.unknown.is_empty());
            }
        }
    }
    Ok(())
}

#[test]
fn complete_outbound_requests_are_identified_without_replaying_their_contents() -> Result<()> {
    let mut rows = requests();
    rows[0]["message"] = json!({"role":"user","content":[
        {"type":"tool_result","tool_use_id":"a","content":"First"},
        {"type":"tool_result","tool_use_id":"b","content":"Second"},
        {"type":"text","text":"Only on the wire"}
    ]});
    rows[1]["shape"]["system"] = json!([]);
    let reading = read(&rows)?;
    assert!(reading.unknown.is_empty() && reading.entries.is_empty());
    rows[0]["sessionId"] = json!("foreign");
    assert!(read(&rows)?.unknown.contains("api-request-blob"));
    Ok(())
}

#[test]
fn malformed_or_ambiguous_records_keep_the_log() -> Result<()> {
    let rows = requests();
    for (index, key, value) in [
        (0, "message", json!({"role":"assistant"})),
        (0, "hash", json!("x".repeat(64))),
        (0, "hash", json!("0".repeat(63))),
        (1, "shapeHash", Value::Null),
        (1, "shape", Value::Null),
        (1, "timestamp", json!("yesterday")),
        (2, "tail", json!([null])),
        (2, "requestDigest", Value::Null),
    ] {
        let mut bad = rows[index].clone();
        bad[key] = value;
        assert!(!read(&[bad])?.unknown.is_empty());
    }
    let blob = rows[0].to_string();
    for duplicate in [
        blob.replacen('{', r#"{"type":"user","#, 1),
        blob.replace(
            r#""type":"api-request-blob""#,
            r#""type":"api-request-blob","type":"progress""#,
        ),
        blob.replacen('{', r#"{"sessionId":"other","#, 1),
        blob.replace(
            r#""role":"assistant""#,
            r#""role":"user","role":"assistant""#,
        ),
    ] {
        assert!(!read_log(&format!("{duplicate}\n"), false)?
            .unknown
            .is_empty());
    }
    let mut mixed = rows;
    mixed.push(
        json!({"type":"user","message":{"role":"user","content":{"future":"unreadable words"}}}),
    );
    mixed.push(json!({"type":"assistant","message":{"role":"assistant","content":"Still here"}}));
    let reading = read(&mixed)?;
    assert!(reading.unknown.contains("user"));
    assert_eq!(reading.entries.len(), 1);
    assert_eq!(reading.entries[0].text, "Still here");
    Ok(())
}

#[test]
fn a_copied_call_cannot_verify_a_local_start() -> Result<()> {
    let mut rows = examples();
    rows[5]["forkedFrom"] = json!({"sessionId":"parent","messageUuid":"original"});
    assert!(read(&rows)?.unknown.contains("call-started"));
    Ok(())
}

#[test]
fn a_request_can_reuse_its_base_without_new_messages_or_tools() -> Result<()> {
    let shape = json!({"system":[]});
    let system = json!({"role":"system","content":[],"output_config":{"effort":"high"}});
    let rows = [
        json!({"type":"api-request-shape","sessionId":"story","timestamp":"2026-01-02T00:00:00Z","version":"test","shapeHash":hash(&shape),"shape":shape}),
        json!({"type":"api-request-blob","sessionId":"story","hash":hash(&system),"message":system}),
        json!({"type":"api-request","sessionId":"story","version":"test","timestamp":"2026-01-02T00:00:00Z",
            "account":"one","base":"previous","cacheControl":[],"echoWireToolInputs":true,
            "keep":1,"params":{"model":"demo"},"querySource":"agent","thread":{"id":"blue"},
            "id":"req","requestDigest":"digest","shapeHash":hash(&shape),"tail":[]}),
    ];
    let reading = read(&rows)?;
    assert!(reading.unknown.is_empty(), "{:?}", reading.unknown);
    assert!(reading.entries.is_empty());
    Ok(())
}

#[test]
fn a_tool_start_needs_the_recorded_input_even_when_wire_inputs_differ() -> Result<()> {
    let mut rows = examples();
    rows[4]["name"] = json!("Edit");
    rows[4]["input"] = json!({"file_path":"toy"});
    rows[5]["message"]["content"][0]["name"] = json!("Edit");
    rows[5]["message"]["content"][0]["input"] = json!({"file_path":"toy","replace_all":false});
    rows[5]["wireToolInputs"] = json!({"t":{"file_path":"toy"}});
    assert!(read(&rows)?.unknown.contains("call-started"));
    rows[5]["wireToolInputs"] = json!({"another":{"file_path":"toy"}});
    assert!(read(&rows)?.unknown.contains("call-started"));
    rows[4]["name"] = json!("mcp__toy__send_to_user");
    rows[4]["input"] = json!({"message":"a different answer"});
    rows[5]["message"]["content"][0]["name"] = rows[4]["name"].clone();
    rows[5]["message"]["content"][0]["input"] = json!({"message":"the saved answer"});
    rows[5]["wireToolInputs"] = json!({"t":rows[4]["input"]});
    assert!(read(&rows)?.unknown.contains("call-started"));
    Ok(())
}

const ARTIFACT: &str = "aabbeedd-1234-4567-8123-0123456789ab";

fn artifact_rows() -> [Value; 2] {
    let frame = json!({
        "type":"frame-link", "sessionId":"story", "timestamp":"2026-01-02T00:00:00Z",
        "artifactCount":1, "path":"/tmp/balloon.html",
        "frameUrl":"https://frames.example.test/balloon", "title":"Balloon sketch"
    });
    let armed = json!({"state":"armed", "writtenAtMs":1767312000000_u64, "title":"Balloon sketch"});
    let monitor = json!({
        "type":"artifact-comment-monitor", "sessionId":"story", "v":1,
        "artifacts":{(ARTIFACT):armed, "01234567-89ab-4def-8123-123456789abc":armed}
    });
    [frame, monitor]
}

#[test]
fn artifact_metadata_leaves_only_the_conversation() -> Result<()> {
    let mut rows = examples();
    rows.extend(artifact_rows());
    let reading = read(&rows)?;
    assert!(reading.unknown.is_empty(), "{:?}", reading.unknown);
    assert_eq!(reading.entries.len(), 1);
    assert_eq!(reading.entries[0].text, "Keep this balloon");
    assert!(reading
        .entries
        .iter()
        .all(|e| !e.text.contains("Balloon sketch")));
    Ok(())
}

#[test]
fn incomplete_or_foreign_artifact_records_hold_the_log() -> Result<()> {
    for row in artifact_rows() {
        assert!(!read_at(std::slice::from_ref(&row), true)?
            .unknown
            .is_empty());
        for (key, value) in [("sessionId", json!("other")), ("comment", json!("keep me"))] {
            let mut bad = row.clone();
            bad[key] = value;
            assert!(!read(&[bad])?.unknown.is_empty());
        }
    }
    let [frame, monitor] = artifact_rows();
    for (key, value) in [
        ("artifactCount", json!(0)),
        ("timestamp", json!("today")),
        ("path", json!("relative.html")),
        ("path", json!("/tmp/balloon.txt")),
        ("frameUrl", json!("http://frames.example.test")),
        ("frameUrl", json!("https:///missing-host")),
        ("title", Value::Null),
    ] {
        let mut bad = frame.clone();
        bad[key] = value;
        assert!(read(&[bad])?.unknown.contains("frame-link"), "{key}");
    }
    for key in ["path", "frameUrl", "title"] {
        let mut bad = frame.clone();
        bad.as_object_mut().unwrap().remove(key);
        assert!(read(&[bad])?.unknown.contains("frame-link"), "{key}");
    }
    for (key, value) in [
        ("state", json!("received")),
        ("writtenAtMs", json!(0)),
        ("writtenAtMs", json!(1.5)),
        ("title", json!(" ")),
        ("comments", json!(["keep me"])),
    ] {
        let mut bad = monitor.clone();
        bad["artifacts"][ARTIFACT][key] = value;
        assert!(
            read(&[bad])?.unknown.contains("artifact-comment-monitor"),
            "{key}"
        );
    }
    let mut bad = monitor.clone();
    bad["artifacts"]["invalid"] = monitor["artifacts"][ARTIFACT].clone();
    assert!(read(&[bad])?.unknown.contains("artifact-comment-monitor"));
    let mut bad = monitor;
    bad["v"] = json!(2);
    assert!(read(&[bad])?.unknown.contains("artifact-comment-monitor"));
    Ok(())
}

#[test]
fn a_torn_user_message_before_a_torn_request_is_still_damaged() -> Result<()> {
    let user = r#"{"type":"user","message":{"role":"user","content":[{""#;
    let shape = r#"{"type":"api-request-shape","sessionId":"story","shape":{"system":[{"type":"text","text":"partial"#;
    let reading = read_log(&format!("{user}{shape}\n"), false)?;
    assert_eq!(reading.entries.len(), 1);
    assert_eq!(reading.entries[0].text, extract::DAMAGED);
    Ok(())
}
