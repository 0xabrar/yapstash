use anyhow::Result;
use extract::Reading;
use serde_json::{json, Value};
use std::{fs, path::Path};

const CODEX: &str = "01a00000-0000-7000-8000-000000000001";

fn read(log: &str, records: &[Value]) -> Result<Reading> {
    let home = tempfile::tempdir()?;
    let path = home.path().join(log);
    fs::create_dir_all(path.parent().unwrap_or(Path::new("")))?;
    let lines: String = records.iter().map(|r| format!("{r}\n")).collect();
    fs::write(path, lines)?;
    let stores = extract::open(home.path())?;
    let found = stores[0].list()?;
    assert_eq!((stores.len(), found.len()), (1, 1));
    stores[0].read(&found[0], None)
}

fn claude(records: &[Value]) -> Result<Vec<String>> {
    let reading = read(".claude/projects/-code/main.jsonl", records)?;
    Ok(reading
        .entries
        .into_iter()
        .map(|e| format!("{} {}: {}", e.who.as_str(), e.kind.as_str(), e.text))
        .collect())
}

fn called(tool: &str, input: Value) -> Value {
    json!({ "type": "assistant", "timestamp": "2026-01-01T00:00:00Z", "message": { "content":
        [{ "type": "tool_use", "id": "t1", "name": tool, "input": input }] } })
}

#[test]
fn a_codex_chat_keeps_what_it_used_before_codex_counted_each_request() -> Result<()> {
    let usage = |input: i64, cached: i64, output: i64| json!({ "input_tokens": input, "cached_input_tokens": cached, "output_tokens": output });
    let total = |usage: Value| json!({ "type": "event_msg", "payload": { "type": "token_count", "info": { "total_token_usage": usage } } });
    let request = |id: &str, now: Value, all: Value| json!({ "type": "token_usage_record", "payload": { "thread_id": CODEX, "response_id": id, "usage": now, "thread_token_usage": all } });
    let reading = read(
        &format!(".codex/sessions/rollout-2026-01-01T00-00-00-{CODEX}.jsonl"),
        &[
            json!({ "type": "session_meta", "payload": { "id": CODEX } }),
            total(usage(1000, 800, 50)),
            request("r1", usage(100, 0, 5), usage(1100, 800, 55)),
            request("r1", usage(100, 0, 5), usage(1100, 800, 55)),
            total(usage(1100, 800, 55)),
            request("r2", usage(110, 100, 6), usage(1210, 900, 61)),
        ],
    )?;
    let tokens = reading.about.tokens;
    assert_eq!(
        (tokens.cached_in, tokens.uncached_in, tokens.output),
        (900, 310, 61)
    );
    Ok(())
}

#[test]
fn the_question_at_the_end_of_a_turn_is_kept_with_its_choices() -> Result<()> {
    let input = json!({ "recap": "Built it.", "ask": "Ship it?", "blocked": true,
                        "actions": [{ "label": "Yes" }, { "label": "Not yet" }] });
    assert_eq!(
        claude(&[called("mcp__ccd_turn__wrap_up", input)])?,
        ["agent shown: Built it.\n\nShip it?\n- Yes\n- Not yet"]
    );
    Ok(())
}

#[test]
fn a_choice_in_a_dialog_is_kept_with_its_preview() -> Result<()> {
    let input = json!({ "questions": [{ "question": "Which?", "options": [
        { "label": "A", "description": "First", "preview": "one: 1\ntwo: 2" }, { "label": "B" }] }] });
    assert_eq!(
        claude(&[called("AskUserQuestion", input)])?,
        ["agent question: Which?\n- A: First\none: 1\ntwo: 2\n- B"]
    );
    Ok(())
}

#[test]
fn findings_and_captions_are_kept_in_full() -> Result<()> {
    let long = "It breaks ".repeat(300) + "here";
    let input = json!({ "level": "high", "findings": [
        { "file": "a.rs", "line": 3, "summary": "Wrong", "failure_scenario": long,
          "severity": "important" },
        { "file": "b.rs", "summary": "Slow", "failure_scenario": "Many files" }] });
    let found = format!(
        "agent shown: a.rs:3 Wrong\nfailure_scenario: {long}\nseverity: important\n\n\
         b.rs Slow\nfailure_scenario: Many files"
    );
    assert_eq!(claude(&[called("ReportFindings", input)])?, [found]);
    assert!(claude(&[called("ReportFindings", json!({ "findings": [] }))])?.is_empty());
    let sent =
        json!({ "files": ["/a/one.png", "/a/two.png"], "caption": long, "status": "normal" });
    assert_eq!(
        claude(&[called("SendUserFile", sent)])?,
        [format!("agent shown: {long}\n/a/one.png\n/a/two.png")]
    );
    let sent = json!({ "files": ["/a/one.png"] });
    assert_eq!(
        claude(&[called("SendUserFile", sent)])?,
        ["agent shown: /a/one.png"]
    );
    Ok(())
}

#[test]
fn a_command_is_kept_with_what_was_typed_after_it() -> Result<()> {
    let typed = |text: &str| json!({ "type": "user", "timestamp": "2026-01-01T00:00:00Z", "message": { "content": text } });
    let log = [
        typed("<command-message>tidy</command-message>\n<command-name>/tidy</command-name>\n<command-args>the last file</command-args>"),
        typed("<command-name>/tidy</command-name>\n<command-args></command-args>"),
    ];
    assert_eq!(
        claude(&log)?,
        [
            "human message: /tidy the last file",
            "injected message: <command-name>/tidy</command-name>\n<command-args></command-args>"
        ]
    );
    Ok(())
}
