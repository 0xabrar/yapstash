use super::*;
use serde_json::json;
use std::{fs::File, io::Write};
use store::Entry;

struct Home {
    folder: tempfile::TempDir,
    log: PathBuf,
}

impl Home {
    fn new(log: &str) -> Result<Self> {
        let folder = tempfile::tempdir()?;
        let log = folder.path().join(".claude/projects/-code").join(log);
        fs::create_dir_all(log.parent().unwrap())?;
        File::create(&log)?;
        Ok(Self { folder, log })
    }

    fn add(&self, text: &str) -> Result<()> {
        let mut log = File::options().append(true).open(&self.log)?;
        Ok(log.write_all(text.as_bytes())?)
    }

    fn read(&self, from: Option<&str>) -> Result<Reading> {
        let claude = open(self.folder.path())?.unwrap();
        let [log] = &claude.list()?[..] else {
            panic!("one log expected")
        };
        claude.read(log, from)
    }
}

fn line(record: Value) -> String {
    let mut line = json!({ "sessionId": "main", "timestamp": "2026-12-01T10:00:00Z" });
    for (key, value) in record.as_object().unwrap() {
        line[key] = value.clone();
    }
    format!("{line}\n")
}

fn user(text: &str) -> Value {
    json!({ "type": "user", "message": { "content": text } })
}

fn called(id: &str, name: &str, input: Value) -> Value {
    json!({ "type": "assistant", "message": { "content":
        [{ "type": "tool_use", "id": id, "name": name, "input": input }] } })
}

fn result(id: &str, error: bool, content: &str, details: Value) -> Value {
    let part = json!({ "type": "tool_result", "tool_use_id": id, "is_error": error,
                       "content": content });
    json!({ "type": "user", "message": { "content": [part] }, "toolUseResult": details })
}

fn brief(entries: &[Entry]) -> Vec<(&str, &str, &str, &str)> {
    entries
        .iter()
        .map(|e| {
            let (_, position) = e.reference.rsplit_once('.').unwrap();
            (position, e.who.as_str(), e.kind.as_str(), &e.text[..])
        })
        .collect()
}

#[test]
fn keeps_words_in_full_and_only_the_time_of_a_tool_call() -> Result<()> {
    let home = Home::new("main.jsonl")?;
    home.add(&line(json!({ "type": "ai-title", "aiTitle": "First" })))?;
    let mut first = user("Look at this");
    first["cwd"] = "/code".into();
    home.add(&line(first))?;
    home.add(&line(
        json!({ "type": "assistant", "message": { "id": "m1", "model": "opus", "content": [
            { "type": "thinking", "thinking": "Hidden" },
            { "type": "text", "text": "Looking" },
            { "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "ls\n-l" } },
            { "type": "tool_use", "id": "t2", "name": "Read", "input": { "file_path": "/a" } },
        ] } }),
    ))?;
    home.add(&line(result("t1", false, "Some output", Value::Null)))?;
    home.add(&line(
        json!({ "type": "custom-title", "customTitle": "Second" }),
    ))?;
    let shown = json!({ "message": "Here\nit is" });
    home.add(&line(called("t3", "mcp__t3-code__send_to_user", shown)))?;
    let recap = json!({ "recap": "Done" });
    home.add(&line(called("t4", "mcp__ccd_turn__wrap_up", recap)))?;
    let proposal = json!({ "title": "Fix it", "prompt": "Fix", "background": "Why" });
    home.add(&line(called(
        "t5",
        "mcp__ccd_session__start_session",
        proposal,
    )))?;
    home.add(&line(
        json!({ "type": "api-request-blob", "message": { "content":
            [{ "type": "tool_use", "id": "t1", "name": "Bash", "input": {} }] } }),
    ))?;

    let reading = home.read(None)?;
    assert_eq!(
        brief(&reading.entries),
        [
            ("L2", "human", "message", "Look at this"),
            ("L3", "agent", "message", "Looking"),
            ("L6T1", "agent", "shown", "Here\nit is"),
            ("L7T1", "agent", "shown", "Done"),
            ("L8T1", "agent-brief", "message", "Fix\n\nWhy"),
        ]
    );
    assert_eq!(reading.entries[4].to.as_deref(), Some("Fix it"));
    let used = reading.entries[1].time;
    assert_eq!(reading.active, [used].into_iter().collect());
    let about = reading.about;
    assert_eq!(about.kind, ChatKind::Main);
    assert_eq!(about.title.as_deref(), Some("Second"));
    assert_eq!(about.project.as_deref(), Some("/code"));
    assert_eq!(about.model.as_deref(), Some("opus"));
    Ok(())
}

#[test]
fn keeps_questions_and_plans_with_what_was_answered() -> Result<()> {
    let home = Home::new("main.jsonl")?;
    let questions = json!([
        { "question": "Which?", "options": [{ "label": "A", "description": "First" },
                                            { "label": "B" }] },
        { "question": "When?", "options": [{ "label": "Now" }] },
    ]);
    let asked = json!({ "questions": questions });
    home.add(&line(called("q1", "AskUserQuestion", asked.clone())))?;
    let before = home.read(None)?;
    let given = json!({ "questions": questions, "answers": { "Which?": "B", "When?": "Later" },
                        "annotations": { "Which?": { "notes": "Not A" } } });
    home.add(&line(result("q1", false, "Answered", given)))?;
    home.add(&line(called("q2", "AskUserQuestion", asked)))?;
    let refusal = "The user doesn't want to proceed with this tool use. To tell you how to \
                   proceed, the user said:\nJust pick";
    home.add(&line(result("q2", true, refusal, "Error".into())))?;
    let plan = json!({ "plan": "# Plan\n1. Go" });
    home.add(&line(called("p1", "ExitPlanMode", plan.clone())))?;
    home.add(&line(result("p1", true, refusal, Value::Null)))?;
    home.add(&line(called("p2", "ExitPlanMode", plan)))?;
    home.add(&line(result("p2", false, "Approved.", Value::Null)))?;

    let question = "Which?\n- A: First\n- B\nWhen?\n- Now";
    assert_eq!(
        brief(&before.entries),
        [("L1T1", "agent", "question", question)]
    );
    let after = home.read(Some(&before.read_up_to))?;
    assert!(!after.whole);
    assert_eq!(
        brief(&after.entries),
        [
            (
                "L2T1",
                "human",
                "answer",
                "Which?\nB\nNot A\n\nWhen?\nLater"
            ),
            ("L3T1", "agent", "question", question),
            ("L4T1", "human", "answer", "Just pick"),
            ("L5T1", "agent", "plan", "# Plan\n1. Go"),
            ("L6T1", "human", "answer", "Just pick"),
            ("L7T1", "agent", "plan", "# Plan\n1. Go"),
            ("L8T1", "human", "answer", "[Approved the plan]"),
        ]
    );
    Ok(())
}

#[test]
fn tells_the_person_from_what_is_put_in_their_name() -> Result<()> {
    let home = Home::new("main.jsonl")?;
    let say = |record: Value| home.add(&line(record));
    let meta = |text: &str| {
        let mut record = user(text);
        record["isMeta"] = true.into();
        record
    };
    let queued = |text: &str, origin: Value| {
        json!({ "type": "attachment", "attachment":
            { "type": "queued_command", "prompt": text, "origin": origin } })
    };
    let notice = "Delegated task node:1 in child thread x completed";
    say(user("<system-reminder>\nNote\n</system-reminder>\n\nMine"))?;
    say(user("<system-reminder>\nNote\n</system-reminder>"))?;
    say(meta("Base directory for this skill: /x\n\nText"))?;
    say(meta("Stop hook feedback"))?;
    say(queued("Also", Value::Null))?;
    say(queued("Other chat", json!({ "kind": "peer" })))?;
    say(queued(notice, Value::Null))?;
    say(json!({ "type": "attachment", "attachment": { "type": "date", "prompt": "No" } }))?;
    let mut side = user("Count");
    side["isSidechain"] = true.into();
    say(side)?;
    let reading = home.read(None)?;
    assert_eq!(
        brief(&reading.entries),
        [
            ("L1", "human", "message", "Mine"),
            ("L4", "injected", "message", "Stop hook feedback"),
            ("L5", "human", "message", "Also"),
            ("L6", "injected", "message", "Other chat"),
            ("L7", "injected", "message", notice),
            ("L9", "agent-brief", "message", "Count"),
        ]
    );
    let queued: Vec<_> = reading.entries.iter().map(|e| e.queued).collect();
    assert_eq!(queued, [false, false, true, true, true, false]);
    Ok(())
}

#[test]
fn what_a_subagent_is_told_first_is_its_brief() -> Result<()> {
    let first = |mut record: Value| -> Result<Reading> {
        let home = Home::new("main/subagents/agent-1.jsonl")?;
        record["isSidechain"] = true.into();
        record["parentUuid"] = Value::Null;
        home.add(&line(record))?;
        let mut later = user("Stop hook feedback");
        later["isSidechain"] = true.into();
        later["isMeta"] = true.into();
        later["parentUuid"] = "1".into();
        home.add(&line(later))?;
        home.read(None)
    };
    let mut skill = user("Review this");
    skill["isMeta"] = true.into();
    let text = "[T3 Code: the agent in another thread sent this] Review this";
    let queued = json!({ "type": "attachment", "attachment":
        { "type": "queued_command", "prompt": text } });
    for (record, text) in [(skill, "Review this"), (queued, text)] {
        assert_eq!(
            brief(&first(record)?.entries),
            [
                ("L1", "agent-brief", "message", text),
                ("L2", "injected", "message", "Stop hook feedback"),
            ]
        );
    }
    Ok(())
}

#[test]
fn links_a_subagent_to_the_chat_that_started_it() -> Result<()> {
    let home = Home::new("main/subagents/agent-1.jsonl")?;
    let about = home.log.with_file_name("agent-1.meta.json");
    fs::write(&about, r#"{"description":"Count them"}"#)?;
    let side = |mut record: Value| {
        record["isSidechain"] = true.into();
        home.add(&line(record))
    };
    side(json!({ "type": "user", "brief": "asked", "message": { "content": "Count" } }))?;
    side(
        json!({ "type": "user", "isMeta": true, "origin": { "kind": "coordinator" },
                 "message": { "content": "Faster" } }),
    )?;
    let report = json!({ "message": "Three" });
    side(called("t1", "SubagentHandback", report))?;
    let reading = home.read(None)?;
    assert_eq!(
        brief(&reading.entries),
        [
            ("L1", "agent-brief", "message", "Count"),
            ("L2", "agent-brief", "message", "Faster"),
            ("L3T1", "agent", "message", "Three"),
        ]
    );
    let to: Vec<_> = reading.entries.iter().map(|e| e.to.as_deref()).collect();
    let me = Some("claude:agent-1@main");
    assert_eq!(to, [me, me, Some("claude:main")]);
    assert!(reading.entries.iter().all(|e| e.copied_from.is_none()));
    assert_eq!(reading.about.kind, ChatKind::Subagent);
    let main = SourceId::new(App::Claude, "main");
    assert_eq!(reading.about.started_by, Some(main));
    assert_eq!(reading.about.title.as_deref(), Some("Count them"));

    fs::write(&about, r#"{"parentAgentId":"0"}"#)?;
    let claude = open(home.folder.path())?.unwrap();
    let me = claude.list()?.remove(0);
    assert_eq!(
        claude.read(&me, None)?.about,
        About {
            title: None,
            ..reading.about
        }
    );
    File::create(home.log.with_file_name("agent-0.jsonl"))?;
    let nested = claude.read(&me, None)?;
    let other = SourceId::new(App::Claude, "agent-0@main");
    assert_eq!(nested.entries[2].to, Some(other.to_string()));
    assert_eq!(nested.about.started_by, Some(other));
    Ok(())
}

#[test]
fn marks_what_was_copied_and_counts_each_reply_once() -> Result<()> {
    let home = Home::new("main.jsonl")?;
    let reply = |id: &str, output: i64| {
        json!({ "type": "assistant", "message": { "id": id, "model": "opus", "content": [],
            "usage": { "input_tokens": 1, "cache_creation_input_tokens": 10,
                       "cache_read_input_tokens": 100, "output_tokens": output } } })
    };
    let mut marked = user("One");
    marked["forkedFrom"] = json!({ "sessionId": "other" });
    home.add(&line(marked))?;
    let mut unmarked = reply("m0", 1000);
    unmarked["sessionId"] = "other".into();
    unmarked["message"]["content"] = "Two".into();
    home.add(&line(unmarked))?;
    home.add(&line(user("Three")))?;
    home.add(&line(reply("m1", 2)))?;
    home.add(&line(reply("m1", 5)))?;
    let first = home.read(None)?;
    let from: Vec<_> = first
        .entries
        .iter()
        .map(|e| e.copied_from.clone())
        .collect();
    let other = Some(SourceId::new(App::Claude, "other"));
    assert_eq!(from, [other.clone(), other, None]);

    home.add(&line(reply("m1", 7)))?;
    home.add(&line(reply("m2", 1)))?;
    let mut notice = reply("m3", 50);
    notice["message"]["model"] = "<synthetic>".into();
    home.add(&line(notice))?;
    let second = home.read(Some(&first.read_up_to))?;
    let tokens = second.about.tokens;
    assert_eq!(
        (tokens.cached_in, tokens.uncached_in, tokens.output),
        (200, 22, 8)
    );
    assert_eq!(second.about.model.as_deref(), Some("opus"));
    assert_eq!(home.read(None)?.about, second.about);
    Ok(())
}

#[test]
fn reads_on_after_an_addition_and_again_after_a_rewrite() -> Result<()> {
    let home = Home::new("main.jsonl")?;
    let empty = home.read(None)?;
    assert!(empty.whole && empty.entries.is_empty());

    let (one, two) = (line(user("One")), line(user("Two")));
    home.add(&one)?;
    home.add(&two[..20])?;
    let first = home.read(Some(&empty.read_up_to))?;
    assert_eq!(brief(&first.entries), [("L1", "human", "message", "One")]);
    home.add(&two[20..])?;
    let second = home.read(Some(&first.read_up_to))?;
    assert!(!second.whole);
    assert_eq!(brief(&second.entries), [("L2", "human", "message", "Two")]);

    let same = home.read(Some(&second.read_up_to))?;
    assert!(!same.whole && same.entries.is_empty());
    assert_eq!(same.read_up_to, second.read_up_to);
    assert_eq!(same.about, second.about);

    fs::write(&home.log, one.replace("One", "Six") + &two)?;
    let rewritten = home.read(Some(&second.read_up_to))?;
    assert!(rewritten.whole && rewritten.entries.len() == 2);
    fs::write(&home.log, &one)?;
    let shorter = home.read(Some(&rewritten.read_up_to))?;
    assert!(shorter.whole && shorter.entries.len() == 1);

    let version = format!("\"version\":{}", Chat::VERSION);
    let older = shorter.read_up_to.replace(&version, "\"version\":0");
    assert!(home.read(Some(&older))?.whole);
    assert!(home.read(Some("not a position"))?.whole);
    Ok(())
}

#[test]
fn half_a_line_is_saved_and_so_is_the_record_behind_it() -> Result<()> {
    let home = Home::new("main.jsonl")?;
    let whole = line(user("Lost"));
    let half = &whole[..whole.len() - 9];
    let note = "[A line of this log was cut off while it was written. This is all of it:]";
    let cut_off = format!("{note}\n{half}");
    home.add(&format!("{half}\n"))?;
    home.add(&format!("{half}{}", line(user("One"))))?;
    home.add(&format!("{{\"a\":?}}{}", line(user("Two"))))?;
    let early = format!("{{\"message\":{}", line(user("Three")).trim_end());
    home.add(&format!("{early}\n"))?;
    home.add(&format!("{{\"a\":\"{}\n", "x".repeat(64 << 10)))?;
    home.add(half)?;
    let first = home.read(None)?;
    assert_eq!(
        brief(&first.entries),
        [
            ("L1", "injected", "message", &*cut_off),
            ("L2T0", "injected", "message", &cut_off),
            ("L2", "human", "message", "One"),
            ("L3", "injected", "message", crate::DAMAGED),
            ("L4", "injected", "message", &format!("{note}\n{early}")),
            ("L5", "injected", "message", crate::DAMAGED),
        ]
    );
    home.add(&whole[whole.len() - 9..])?;
    let second = home.read(Some(&first.read_up_to))?;
    assert_eq!(brief(&second.entries), [("L6", "human", "message", "Lost")]);
    Ok(())
}

#[test]
fn a_damaged_line_costs_only_itself() -> Result<()> {
    let damaged = "[A line of this log is damaged and could not be read.]";
    let home = Home::new("main.jsonl")?;
    home.add("{\"type\":us\n\n")?;
    home.add(&line(user("One")))?;
    let mut log = File::options().append(true).open(&home.log)?;
    log.write_all(b"{\"a\":\"\xff\xfe\"}\n")?;
    home.add(line(user("Two")).trim_end())?;
    let first = home.read(None)?;
    assert_eq!(
        brief(&first.entries),
        [
            ("L1", "injected", "message", damaged),
            ("L3", "human", "message", "One"),
            ("L4", "injected", "message", damaged),
            ("L5", "human", "message", "Two"),
        ]
    );
    assert!(first.entries[0].time > 0);
    home.add("\n")?;
    let second = home.read(Some(&first.read_up_to))?;
    assert!(!second.whole && second.entries.is_empty());

    let part = "x".repeat(1 << 20);
    for _ in 0..129 {
        home.add(&part)?;
    }
    home.add("\n")?;
    home.add(&line(user("Three")))?;
    let third = home.read(Some(&second.read_up_to))?;
    assert!(!third.whole);
    assert_eq!(
        brief(&third.entries),
        [
            ("L6", "injected", "message", damaged),
            ("L7", "human", "message", "Three"),
        ]
    );
    Ok(())
}

#[test]
fn a_log_that_is_there_twice_is_one_chat() -> Result<()> {
    let home = Home::new("main.jsonl")?;
    home.add(&line(user("One")))?;
    let copy = home
        .folder
        .path()
        .join(".claude/projects/-other/main.jsonl");
    fs::create_dir_all(copy.parent().unwrap())?;
    fs::write(&copy, line(user("One")) + &line(user("Two")))?;
    fs::write(copy.with_file_name("notes.txt"), "No log")?;
    assert_eq!(home.read(None)?.entries.len(), 2);
    Ok(())
}

#[test]
fn what_an_agent_tells_another_stays_with_the_one_it_went_to() -> Result<()> {
    let home = Home::new("main.jsonl")?;
    let brief = json!({ "description": "Count", "prompt": "Count the pears" });
    let more = json!({ "to": "a1", "message": "Only the ripe ones" });
    let task = json!({ "title": "Peel", "task": "Peel them" });
    for (id, tool, input) in [
        ("t1", "Agent", brief),
        ("t2", "SendMessage", more),
        ("t3", "mcp__t3-code__delegate_task", task),
    ] {
        home.add(&line(called(id, tool, input)))?;
        home.add(&line(result(id, false, "Sent", json!({ "agentId": "a1" }))))?;
    }
    let read = home.read(None)?;
    assert!(read.entries.is_empty(), "{:?}", read.entries);
    assert!(!read.active.is_empty());
    assert!(read.unknown.is_empty(), "{:?}", read.unknown);
    Ok(())
}

#[test]
fn an_agent_of_a_workflow_reports_to_the_session() -> Result<()> {
    let report = json!({ "pears": 3, "note": "Two were bruised" });
    let text = serde_json::to_string_pretty(&report)?;
    for (log, to) in [
        ("main/subagents/agent-1.jsonl", Some("claude:main")),
        ("main.jsonl", None),
    ] {
        let home = Home::new(log)?;
        let mut record = called("t1", "StructuredOutput", report.clone());
        record["isSidechain"] = to.is_some().into();
        home.add(&line(record))?;
        let [said] = &home.read(None)?.entries[..] else {
            panic!("one report expected")
        };
        assert_eq!((said.who, said.kind), (Who::Agent, EntryKind::Message));
        assert_eq!((&said.text, said.to.as_deref()), (&text, to));
    }
    Ok(())
}

#[test]
fn a_report_without_words_is_still_a_report() -> Result<()> {
    let home = Home::new("main/subagents/agent-1.jsonl")?;
    let report = json!({ "passed": false, "failures": 3 });
    for (id, input) in [("t1", report.clone()), ("t2", json!({ "type": "ripe" }))] {
        let mut record = called(id, "StructuredOutput", input);
        record["isSidechain"] = true.into();
        home.add(&line(record))?;
    }
    let read = home.read(None)?;
    let said: Vec<_> = read.entries.iter().map(|e| &e.text[..]).collect();
    let first = serde_json::to_string_pretty(&report)?;
    assert_eq!(said, [&first[..], "{\n  \"type\": \"ripe\"\n}"]);
    Ok(())
}

#[test]
fn a_message_in_a_field_with_another_name_is_reported() -> Result<()> {
    for (tool, input) in [
        ("SubagentHandback", json!({ "report": "Three pears" })),
        ("ExitPlanMode", json!({ "plan": ["Climb the ladder"] })),
        ("PushNotification", json!({ "body": "Three pears" })),
        (
            "ReportFindings",
            json!({ "findings": { "summary": "Rot" } }),
        ),
        (
            "mcp__t3-code__send_to_user",
            json!({ "text": "Three pears" }),
        ),
    ] {
        let home = Home::new("main.jsonl")?;
        home.add(&line(called("t1", tool, input)))?;
        let unknown = home.read(None)?.unknown;
        assert!(unknown.iter().any(|kind| kind.contains(tool)), "{tool}");
    }
    Ok(())
}

#[test]
fn what_t3_tells_a_new_provider_is_a_copy_of_the_thread() -> Result<()> {
    let home = Home::new("main.jsonl")?;
    let summary = "Context handoff (full_thread_summary):\nProvider context handoff. \
                   Thread: abc-1. Covered app runs: 1-2.";
    home.add(&line(user(summary)))?;
    home.add(&line(user(
        "[Historical user; user_message; thread=abc-1; run=1]\nGo",
    )))?;
    home.add(&line(user("Go")))?;
    let copied: Vec<_> = home
        .read(None)?
        .entries
        .into_iter()
        .map(|e| e.copied_from)
        .collect();
    let thread = Some(SourceId::new(App::T3, "abc-1"));
    assert_eq!(copied, [thread.clone(), thread, None]);
    Ok(())
}

#[test]
fn a_log_is_only_gone_when_its_project_folder_is_still_there() -> Result<()> {
    let home = Home::new("main/subagents/agent-1.jsonl")?;
    let claude = open(home.folder.path())?.unwrap();
    let me = claude.list()?.remove(0);
    assert!(!claude.is_gone(&me)?);
    let project = home.folder.path().join(".claude/projects/-code");
    let hidden = home.folder.path().join("hidden");
    fs::rename(&project, &hidden)?;
    assert!(!claude.is_gone(&me)?);
    std::os::unix::fs::symlink(&hidden, &project)?;
    fs::remove_dir_all(hidden.join("main"))?;
    assert!(!claude.is_gone(&me)?);
    fs::remove_file(&project)?;
    fs::rename(&hidden, &project)?;
    assert!(claude.is_gone(&me)?);
    Ok(())
}

#[test]
fn a_replacement_prompt_removes_the_old_turn_on_replay() -> Result<()> {
    let home = Home::new("main.jsonl")?;
    let add = |id: &str, parent: Option<&str>, mut record: Value| {
        record["uuid"] = id.into();
        record["parentUuid"] = json!(parent);
        home.add(&line(record))
    };
    add("u", None, user("start"))?;
    add(
        "a",
        Some("u"),
        json!({"type":"assistant","message":{"content":"answer"}}),
    )?;
    add("old", Some("a"), user("same"))?;
    add("t", Some("old"), called("call", "Read", json!({})))?;
    add("next", Some("t"), user("later"))?;
    let before = home.read(None)?;
    assert!(!before.active.is_empty());
    add("new", Some("a"), user("same"))?;
    let replaced = home.read(Some(&before.read_up_to))?;
    assert!(replaced.whole);
    assert_eq!(
        brief(&replaced.entries),
        [
            ("L1", "human", "message", "start"),
            ("L2", "agent", "message", "answer"),
            ("L6", "human", "message", "same"),
        ]
    );
    assert!(replaced.active.is_empty());
    assert_eq!(
        replaced
            .places
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        ["u", "a", "new"]
    );
    let full = home.read(None)?;
    assert_eq!(full.entries, replaced.entries);
    assert_eq!(full.read_up_to, replaced.read_up_to);
    assert!(!home.read(Some(&replaced.read_up_to))?.whole);
    Ok(())
}

#[test]
fn parallel_results_file_history_and_compaction_keep_previous_turns() -> Result<()> {
    let home = Home::new("main.jsonl")?;
    for (id, mut record) in [
        ("u", user("before")),
        ("a", called("one", "Edit", json!({}))),
        ("b", called("two", "Read", json!({}))),
        ("r", result("one", false, "", json!({}))),
        ("s", result("two", false, "", json!({}))),
        ("f", json!({"type":"file-history-snapshot"})),
        ("c", json!({"type":"system","subtype":"compact_boundary"})),
        ("v", user("after")),
    ] {
        if id != "c" {
            record["uuid"] = id.into();
        }
        record["parentUuid"] = if matches!(id, "u" | "v" | "c") {
            Value::Null
        } else {
            "u".into()
        };
        home.add(&line(record))?;
    }
    let read = home.read(None)?;
    let said: Vec<_> = read.entries.iter().map(|e| &e.text[..]).collect();
    assert_eq!(said, ["before", "after"]);
    let places: Vec<_> = read.places.iter().map(|p| &p.id[..]).collect();
    assert_eq!(places, ["u", "a", "b", "v"]);
    Ok(())
}

#[test]
fn a_claude_uuid_and_call_are_distinct_even_when_the_ids_match() -> Result<()> {
    let home = Home::new("main.jsonl")?;
    let mut first = user("Go");
    first["uuid"] = "a".into();
    home.add(&line(first))?;
    home.add(&line(called("a", "StructuredOutput", json!({"pears":3}))))?;
    let entries = home.read(None)?.entries;
    assert_eq!(
        entries[0].native_id.as_deref(),
        Some(r#"["claude:main","a",false,"message"]"#)
    );
    assert_eq!(
        entries[1].native_id.as_deref(),
        Some(r#"["claude:main","a",true,"message"]"#)
    );
    Ok(())
}

#[test]
fn cache_eligibility_is_not_a_change_to_the_chat() -> Result<()> {
    let home = Home::new("main.jsonl")?;
    home.add(&line(user("One")))?;
    let before = home.read(None)?;
    let mut after = before.clone();
    let mut position: Value = serde_json::from_str(&before.read_up_to)?;
    position["cacheable"] = json!(!position["cacheable"].as_bool().unwrap());
    after.read_up_to = position.to_string();
    assert!(after.clone().same_history(&before));
    position["version"] = json!(0);
    after.read_up_to = position.to_string();
    assert!(after.clone().same_history(&before));
    position["check"] = json!("different bytes");
    after.read_up_to = position.to_string();
    assert!(!after.same_history(&before));
    Ok(())
}

#[test]
fn only_a_verified_prefix_can_resume_a_log() -> Result<()> {
    let home = Home::new("main.jsonl")?;
    let first = line(user("One"));
    home.add(first.trim_end())?;
    let saved = home.read(None)?.read_up_to;
    home.add("\n")?;
    home.add(&line(user("Two")))?;
    let next = home.read(Some(&saved))?;
    assert_eq!(brief(&next.entries), [("L2", "human", "message", "Two")]);
    assert!(logs::verified_extension(
        &home.log,
        &saved,
        &next.read_up_to
    )?);

    let mut incomplete_stamp: Value = serde_json::from_str(&saved)?;
    incomplete_stamp["file"] = json!({"changed": incomplete_stamp["file"]["changed"], "size": incomplete_stamp["file"]["size"]});
    let incomplete_stamp = incomplete_stamp.to_string();
    assert!(logs::verified_extension(
        &home.log,
        &incomplete_stamp,
        &next.read_up_to
    )?);
    assert!(home.read(Some(&incomplete_stamp))?.whole);
    fs::write(&home.log, first.replace("One", "Six"))?;
    assert!(!logs::verified_extension(
        &home.log,
        &saved,
        &next.read_up_to
    )?);
    Ok(())
}

#[test]
fn appended_requests_check_their_own_envelopes() -> Result<()> {
    use sha2::{Digest, Sha256};
    let home = Home::new("main.jsonl")?;
    home.add(&line(user("What time is it?")))?;
    let before = home.read(None)?;
    let message = json!({"role":"user","content":[{"type":"text","text":"Request only"}]});
    let hash = format!("{:x}", Sha256::digest(message.to_string()));
    for row in [
        json!({"type":"api-request-route","sessionId":"main"}),
        json!({"type":"api-request-blob","sessionId":"main","message":message,"hash":hash}),
        json!({"type":"api-request","sessionId":"main","id":"r","requestDigest":"d","shapeHash":"s","tail":[hash]}),
    ] {
        home.add(&format!("{row}\n"))?;
    }
    let next = home.read(Some(&before.read_up_to))?;
    assert!(!next.whole && next.unknown.is_empty() && next.entries.is_empty());
    home.add("{\"type\":\"api-request-route\",\"sessionId\":\"other\"}\n")?;
    assert!(home
        .read(Some(&next.read_up_to))?
        .unknown
        .contains("api-request-route"));
    Ok(())
}
