use super::*;
use std::{fs::File, io::Write};
use store::Entry;

const ID: &str = "01a00000-0000-7000-8000-000000000001";
const OTHER: &str = "01a00000-0000-7000-8000-000000000002";

struct Home {
    folder: tempfile::TempDir,
    log: PathBuf,
}

impl Home {
    fn new(meta: Value) -> Result<Self> {
        let folder = tempfile::tempdir()?;
        let log = folder.path().join(format!(
            ".codex/sessions/2026/12/01/rollout-2026-12-01T10-00-00-{ID}.jsonl"
        ));
        fs::create_dir_all(log.parent().unwrap())?;
        File::create(&log)?;
        let home = Self { folder, log };
        let mut about = json!({ "id": ID, "cwd": "/code", "thread_source": "user" });
        for (key, value) in meta.as_object().unwrap() {
            about[key] = value.clone();
        }
        home.add("session_meta", about)?;
        Ok(home)
    }

    fn add(&self, kind: &str, payload: Value) -> Result<()> {
        self.write(json!({ "type": kind, "payload": payload }))
    }

    fn write(&self, mut record: Value) -> Result<()> {
        record["timestamp"] = "2026-12-01T10:00:00Z".into();
        let mut log = File::options().append(true).open(&self.log)?;
        Ok(writeln!(log, "{record}")?)
    }

    fn say(&self, role: &str, text: &str) -> Result<()> {
        self.add("response_item", message(role, text))
    }

    fn call(&self, name: &str, arguments: Value) -> Result<()> {
        self.add(
            "response_item",
            json!({ "type": "function_call", "name": name, "call_id": "c1",
                    "arguments": arguments.to_string() }),
        )
    }

    fn script(&self, script: &str) -> Result<()> {
        self.add(
            "response_item",
            json!({ "type": "custom_tool_call", "name": "exec", "input": script }),
        )
    }

    fn read(&self, from: Option<&str>) -> Result<Reading> {
        let codex = open(self.folder.path())?.unwrap();
        let [log] = &codex.list()?[..] else {
            panic!("one log expected")
        };
        assert_eq!(log.id, SourceId::new(App::Codex, ID));
        codex.read(log, from)
    }
}

fn message(role: &str, text: &str) -> Value {
    json!({ "type": "message", "role": role, "content": [{ "type": "input_text", "text": text }] })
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
    let home = Home::new(json!({ "title": "Maps" }))?;
    home.say("developer", "Instructions")?;
    home.say(
        "user",
        "<environment_context>\nHere\n</environment_context>",
    )?;
    home.say("user", "Look")?;
    home.say("assistant", "Looking")?;
    home.add("turn_context", json!({ "model": "gpt" }))?;
    home.script(
        "const r=await Promise.all([tools.exec_command({cmd:'ls \\'a b\\'',limit:1}),\n\
         tools.web__run({open:[{ref_id:\"x)\"}]})]);text(r)",
    )?;
    home.script("text(await tools.apply_patch(`*** Begin Patch\n*** Update File: a.rs\n+new\n*** End Patch`))")?;
    home.script("text(load('r'))")?;
    home.call("wait", json!({ "cell_id": "g1" }))?;
    home.call(
        "send_message_to_user_async",
        json!({ "message": "Here\nit is" }),
    )?;
    home.add(
        "response_item",
        json!({ "type": "function_call", "name": "spawn_agent", "namespace": "collaboration",
                "encrypted_content": "gAAA",
                "arguments": r#"{"task_name":"docs","message":"gAAA"}"# }),
    )?;
    home.add(
        "response_item",
        json!({ "type": "custom_tool_call_output", "call_id": "c1", "output": "Some output" }),
    )?;
    let reading = home.read(None)?;
    assert_eq!(
        brief(&reading.entries),
        [
            ("L4", "human", "message", "Look"),
            ("L5", "agent", "message", "Looking"),
            ("L11T1", "agent", "shown", "Here\nit is"),
        ]
    );
    assert!(!reading.active.is_empty());
    assert!(reading.unknown.is_empty(), "{:?}", reading.unknown);
    let about = reading.about;
    assert_eq!(about.kind, ChatKind::Main);
    assert_eq!(about.title.as_deref(), Some("Maps"));
    assert_eq!(about.project.as_deref(), Some("/code"));
    assert_eq!(about.model.as_deref(), Some("gpt"));
    Ok(())
}

#[test]
fn what_a_script_said_is_kept_and_its_commands_are_not() -> Result<()> {
    let home = Home::new(json!({}))?;
    let ran = |item: Value| {
        let mut item = item;
        item["type"] = "McpToolCall".into();
        item["server"] = "t3-code".into();
        home.add(
            "event_msg",
            json!({ "type": "item_completed", "item": item }),
        )
    };
    home.script("await tools.exec_command({cmd:'ls'});await tools.mcp__t3_code__send(all)")?;
    let first = home.read(None)?;
    assert!(first.entries.is_empty() && !first.active.is_empty());
    home.add(
        "event_msg",
        json!({ "type": "item_completed", "item": { "type": "CommandExecution",
                "id": "exec-1", "command": ["/bin/bash", "-lc", "ls"] } }),
    )?;
    let shown = json!({ "message": "See" });
    ran(json!({ "id": "exec-2", "tool": "send_to_user", "arguments": shown }))?;
    let said = json!({ "threadId": "pears", "message": "Only the ripe ones" });
    ran(json!({ "id": "exec-3", "tool": "t3_thread_send", "arguments": said }))?;
    let second = home.read(Some(&first.read_up_to))?;
    assert!(!second.whole);
    assert_eq!(brief(&second.entries), [("L4T1", "agent", "shown", "See")]);
    Ok(())
}

#[test]
fn words_for_the_user_in_another_field_are_reported() -> Result<()> {
    let home = Home::new(json!({}))?;
    home.call("send_to_user", json!({ "text": "Three pears" }))?;
    assert_eq!(home.read(None)?.unknown.len(), 1);
    let home = Home::new(json!({}))?;
    let item = json!({ "id": "exec-1", "type": "McpToolCall", "server": "t3-code",
                       "tool": "send_to_user", "arguments": { "text": "Three pears" } });
    home.add(
        "event_msg",
        json!({ "type": "item_completed", "item": item }),
    )?;
    assert_eq!(home.read(None)?.unknown.len(), 1);
    Ok(())
}

#[test]
fn keeps_questions_with_what_was_answered() -> Result<()> {
    let home = Home::new(json!({}))?;
    home.call(
        "request_user_input",
        json!({ "questions": [{ "id": "q", "question": "Which?",
                "options": [{ "label": "A", "description": "First" }] }] }),
    )?;
    home.add(
        "response_item",
        json!({ "type": "function_call_output", "call_id": "c1",
                "output": r#"{"answers":{"q":{"answers":["A","now"]}}}"# }),
    )?;
    home.call(
        "request_user_input_async",
        json!({ "questions": [{ "title": "When?", "options": ["Now"] }] }),
    )?;
    let first = home.read(None)?;
    home.say("user", "Wait\nWhen?")?;
    home.say("user", "When?\nLater")?;
    home.say("user", "When?\nLater")?;
    home.say(
        "user",
        "<send_user_message_question_reply>[{\"question\":\"Who?\",\"answer\":\"Me\"}]</send_user_message_question_reply>",
    )?;
    let second = home.read(Some(&first.read_up_to))?;
    assert_eq!(
        brief(&first.entries),
        [
            ("L2T1", "agent", "question", "Which?\n- A: First"),
            ("L3T1", "human", "answer", "Which?\nA, now"),
            ("L4T1", "agent", "question", "When?\n- Now"),
        ]
    );
    assert_eq!(
        brief(&second.entries),
        [
            ("L5", "human", "message", "Wait\nWhen?"),
            ("L6", "human", "answer", "When?\nLater"),
            ("L7", "human", "message", "When?\nLater"),
            ("L8", "human", "answer", "Who?\nMe"),
        ]
    );
    Ok(())
}

#[test]
fn a_question_with_a_secret_in_it_still_finds_its_answer() -> Result<()> {
    let home = Home::new(json!({}))?;
    let asked = "Keep password=hunter2 ?";
    home.call(
        "request_user_input_async",
        json!({ "questions": [{ "title": asked, "options": ["Yes"] }] }),
    )?;
    let first = home.read(None)?;
    assert!(!first.read_up_to.contains("hunter2"));
    home.say("user", &format!("{asked}\nYes"))?;
    let second = home.read(Some(&first.read_up_to))?;
    assert_eq!(second.entries[0].kind, EntryKind::Answer);
    Ok(())
}

#[test]
fn a_subagent_names_the_chat_that_started_it() -> Result<()> {
    let source = json!({ "subagent": { "thread_spawn": { "parent_thread_id": OTHER } } });
    for meta in [
        json!({ "thread_source": "subagent", "parent_thread_id": OTHER }),
        json!({ "thread_source": "subagent", "source": source }),
    ] {
        let home = Home::new(meta)?;
        home.say("user", "Look")?;
        let first = home.read(None)?;
        home.say("assistant", "Looked")?;
        let second = home.read(Some(&first.read_up_to))?;
        assert!(!second.whole);
        for about in [first.about, second.about] {
            assert_eq!(about.started_by, Some(SourceId::new(App::Codex, OTHER)));
        }
    }
    let home = Home::new(json!({}))?;
    assert_eq!(home.read(None)?.about.started_by, None);
    Ok(())
}

#[test]
fn a_review_by_the_guardian_is_no_chat() -> Result<()> {
    let home = Home::new(json!({ "source": { "subagent": { "other": "guardian" } } }))?;
    home.say("assistant", "Allowed")?;
    let plain = fs::read(&home.log)?;
    for compressed in [false, true] {
        if compressed {
            fs::remove_file(&home.log)?;
            let log = home.log.with_extension("jsonl.zst");
            fs::write(log, zstd::encode_all(&plain[..], 0)?)?;
        }
        let codex = open(home.folder.path())?.unwrap();
        assert!(codex.list()?.is_empty());
        let reviews = guardian_reviews(home.folder.path())?;
        assert_eq!(reviews.len(), 1);
        assert_eq!(reviews[0].id, SourceId::new(App::Codex, ID));
        assert_eq!(codex.read(&reviews[0], None)?.entries.len(), 1);
    }
    let home = Home::new(json!({ "base_instructions": "The guardian", "source": "cli" }))?;
    assert_eq!(home.read(None)?.entries.len(), 0);
    assert!(guardian_reviews(home.folder.path())?.is_empty());
    Ok(())
}

#[test]
fn marks_what_a_subagent_was_given_of_another_chat() -> Result<()> {
    let home = Home::new(
        json!({ "thread_source": "subagent", "agent_path": "/root/docs",
        "forked_from_id": OTHER, "subagent_history_start_ordinal": 10 }),
    )?;
    let numbered = |n: i64, kind: &str, payload: Value| {
        home.write(json!({ "type": kind, "ordinal": n, "payload": payload }))
    };
    numbered(1, "session_meta", json!({ "id": OTHER, "cwd": "/other" }))?;
    numbered(2, "turn_context", json!({ "model": "theirs" }))?;
    numbered(3, "response_item", message("assistant", "Before"))?;
    numbered(10, "turn_context", json!({ "model": "mine" }))?;
    numbered(11, "response_item", message("user", "Count"))?;
    let report = |part: &str| {
        json!({ "type": "agent_message", "content": [
            { "type": "input_text", "text": "Payload:\nThree" }, { "type": part, "text": "" }] })
    };
    numbered(12, "response_item", report("input_text"))?;
    numbered(13, "response_item", report("encrypted_content"))?;
    let reading = home.read(None)?;
    assert_eq!(
        brief(&reading.entries),
        [
            ("L4", "agent", "message", "Before"),
            ("L6", "agent-brief", "message", "Count"),
            ("L7", "injected", "message", "Payload:\nThree\n"),
        ]
    );
    let copied: Vec<_> = reading
        .entries
        .iter()
        .map(|e| e.copied_from.clone())
        .collect();
    assert_eq!(copied, [Some(SourceId::new(App::Codex, OTHER)), None, None]);
    let me = format!("codex:{ID}");
    assert_eq!(reading.entries[1].to.as_ref(), Some(&me));
    assert_eq!(reading.about.kind, ChatKind::Subagent);
    assert_eq!(reading.about.title.as_deref(), Some("/root/docs"));
    assert_eq!(reading.about.project.as_deref(), Some("/code"));
    assert_eq!(reading.about.model.as_deref(), Some("mine"));
    Ok(())
}

#[test]
fn counts_each_request_once() -> Result<()> {
    let home = Home::new(json!({}))?;
    let usage = |input: i64| json!({ "input_tokens": input, "cached_input_tokens": 100, "output_tokens": 1 });
    let total = |input| {
        home.add(
            "event_msg",
            json!({ "type": "token_count", "info": { "total_token_usage": usage(input) } }),
        )
    };
    let request = |thread: &str, id: &str, input| {
        home.add(
            "token_usage_record",
            json!({ "thread_id": thread, "response_id": id, "usage": usage(input) }),
        )
    };
    let tokens = |reading: &Reading| {
        let tokens = reading.about.tokens;
        (tokens.cached_in, tokens.uncached_in, tokens.output)
    };
    total(110)?;
    total(130)?;
    home.add("event_msg", json!({ "type": "token_count", "info": null }))?;
    let first = home.read(None)?;
    assert_eq!(tokens(&first), (100, 30, 1));
    request(OTHER, "r0", 900)?;
    request(ID, "r1", 110)?;
    request(ID, "r1", 110)?;
    total(500)?;
    request(ID, "r2", 105)?;
    let second = home.read(Some(&first.read_up_to))?;
    assert_eq!(tokens(&second), (200, 15, 2));
    Ok(())
}

#[test]
fn a_log_that_moves_or_is_compressed_stays_the_same_chat() -> Result<()> {
    let mut home = Home::new(json!({}))?;
    home.say("user", &"Long ".repeat(2000))?;
    let first = home.read(None)?;
    assert!(first.whole && first.entries.len() == 1);

    let archive = home.folder.path().join(".codex/archived_sessions");
    fs::create_dir(&archive)?;
    let archived = archive.join(home.log.file_name().unwrap());
    fs::rename(&home.log, &archived)?;
    home.log = archived;
    let moved = home.read(Some(&first.read_up_to))?;
    assert!(!moved.whole && moved.entries.is_empty());
    home.say("assistant", "Two")?;
    let second = home.read(Some(&moved.read_up_to))?;
    assert_eq!(brief(&second.entries), [("L3", "agent", "message", "Two")]);

    home.say("assistant", "Three")?;
    let text = fs::read(&home.log)?;
    let compressed = home.log.with_extension("jsonl.zst");
    fs::write(&compressed, zstd::encode_all(&text[..], 3)?)?;
    let both = home.read(Some(&second.read_up_to))?;
    assert!(!both.whole && both.entries.len() == 1);
    fs::remove_file(&home.log)?;
    let third = home.read(Some(&second.read_up_to))?;
    assert!(!third.whole);
    assert_eq!(brief(&third.entries), [("L4", "agent", "message", "Three")]);
    let after = home.read(Some(&both.read_up_to))?;
    assert!(!after.whole && after.entries.is_empty());
    assert_eq!(home.read(None)?.entries.len(), 3);

    let half = fs::read(&compressed)?;
    fs::write(&compressed, &half[..half.len() / 2])?;
    assert!(home.read(None).is_err());

    let codex = open(home.folder.path())?.unwrap();
    let log = codex.list()?.remove(0);
    assert!(!codex.is_gone(&log)?);
    fs::remove_file(&compressed)?;
    assert!(codex.is_gone(&log)?);
    fs::remove_dir(&archive)?;
    assert!(!codex.is_gone(&log)?);
    Ok(())
}

#[test]
fn finds_titles_in_codex_own_lists() -> Result<()> {
    let home = Home::new(json!({ "title": "Header" }))?;
    let codex = home.folder.path().join(".codex");
    let title = |from: Option<&str>| -> Result<_> {
        let reading = home.read(from)?;
        Ok((reading.about.title.unwrap(), reading.read_up_to))
    };
    assert_eq!(title(None)?.0, "Header");
    let list = format!("{{\"id\":\"{ID}\",\"thread_name\":\"Listed\"}}\n{{\"id\":");
    fs::write(codex.join("session_index.jsonl"), list)?;
    assert_eq!(title(None)?.0, "Listed");
    for (version, name) in [(9, "Old"), (10, "New")] {
        let db = rusqlite::Connection::open(codex.join(format!("state_{version}.sqlite")))?;
        db.execute_batch("CREATE TABLE threads (id TEXT, name TEXT)")?;
        db.execute("INSERT INTO threads VALUES (?1, ?2)", [ID, name])?;
    }
    let (named, position) = title(None)?;
    assert_eq!(named, "New");
    for file in ["state_9.sqlite", "state_10.sqlite", "session_index.jsonl"] {
        fs::remove_file(codex.join(file))?;
    }
    assert_eq!(title(Some(&position))?.0, "New");
    fs::write(codex.join("state_11.sqlite"), "not a database")?;
    assert_eq!(title(None)?.0, "Header");
    Ok(())
}

#[test]
fn rollback_replaces_saved_turns() -> Result<()> {
    let home = Home::new(json!({}))?;
    home.say("user", "keep")?;
    home.say("assistant", "kept")?;
    home.add("event_msg", json!({"type":"task_started"}))?;
    home.say("user", "<environment_context>setup")?;
    home.say("user", "discard")?;
    home.call(
        "request_user_input",
        json!({"questions":[{"id":"q","question":"Which?"}]}),
    )?;
    home.say("assistant", "discard too")?;
    let old = home.read(None)?;
    assert!(old.entries.iter().any(|e| e.kind == EntryKind::Question));
    home.add(
        "event_msg",
        json!({"type":"thread_rolled_back","num_turns":1}),
    )?;
    home.add(
        "response_item",
        json!({"type":"function_call_output","call_id":"c1",
        "output":json!({"answers":{"q":{"answers":["wrong"]}}}).to_string()}),
    )?;
    home.say("user", "replacement")?;
    let updated = home.read(Some(&old.read_up_to))?;
    assert!(updated.whole);
    assert!(updated.places.is_empty());
    assert_eq!(brief(&updated.entries), brief(&home.read(None)?.entries));
    assert_eq!(
        updated
            .entries
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>(),
        ["keep", "kept", "replacement"]
    );
    home.say("assistant", "new")?;
    let next = home.read(Some(&updated.read_up_to))?;
    assert!(!next.whole);
    assert_eq!(next.entries[0].text, "new");
    home.add(
        "event_msg",
        json!({"type":"thread_rolled_back","num_turns":2}),
    )?;
    assert!(home.read(Some(&next.read_up_to))?.entries.is_empty());
    Ok(())
}

/// A rollback counts the messages it removes. With one that can't be read, it hides an earlier one.
#[test]
fn a_new_kind_of_record_is_noticed_even_when_a_rollback_hides_it() -> Result<()> {
    let home = Home::new(json!({}))?;
    home.say("user", "still in the chat")?;
    home.add(
        "response_item",
        json!({"type":"message_v2","body":"was rolled back"}),
    )?;
    home.add(
        "event_msg",
        json!({"type":"thread_rolled_back","num_turns":1}),
    )?;
    let reading = home.read(None)?;
    assert!(reading.entries.is_empty());
    assert_eq!(
        reading.unknown.into_iter().collect::<Vec<_>>(),
        ["response_item/message_v2"]
    );
    Ok(())
}

#[test]
fn a_new_kind_of_record_is_noticed_in_the_log_a_fork_goes_on_from() -> Result<()> {
    let home = Home::new(json!({}))?;
    let base = format!(
        "{}\n{}\n",
        json!({"ordinal":0,"type":"session_meta","payload":{"id":ID}}),
        json!({"ordinal":1,"type":"response_item","payload":{"type":"message_v2","body":"Not read"}})
    );
    fs::write(&home.log, &base)?;
    let fork = home
        .log
        .with_file_name(format!("rollout-date-{OTHER}.jsonl"));
    let header = json!({"ordinal":2,"type":"session_meta","payload":{"id":OTHER,"forked_from_id":ID,
        "history_base":{"thread_id":ID,"end_byte_offset":base.len(),"end_ordinal_exclusive":2}}});
    let reply = json!({"ordinal":3,"type":"response_item","payload":message("assistant","Reply")});
    fs::write(&fork, format!("{header}\n{reply}\n"))?;
    let codex = open(home.folder.path())?.unwrap();
    let all = codex.list()?;
    let fork = all.iter().find(|f| f.id.id == OTHER).unwrap();
    let reading = codex.read(fork, None)?;
    assert_eq!(reading.entries.len(), 1);
    assert_eq!(
        reading.unknown.into_iter().collect::<Vec<_>>(),
        ["response_item/message_v2"]
    );
    Ok(())
}

#[test]
fn nested_fork_reads_only_proven_prefixes() -> Result<()> {
    let home = Home::new(json!({}))?;
    let revision = "01a00000-0000-7000-8000-000000000003";
    let version = home
        .log
        .with_file_name(format!("rollout-date-{ID}_{revision}.jsonl"));
    let fork = home
        .log
        .with_file_name(format!("rollout-date-{OTHER}.jsonl"));
    let header = |n: u64, meta: Value| {
        format!(
            "{}\n",
            json!({"ordinal":n,"type":"session_meta","payload":meta})
        )
    };
    let say = |n: u64, text: &str| {
        format!(
            "{}\n",
            json!({"ordinal":n,"type":"response_item","payload":message("user",text)})
        )
    };
    let first = header(0, json!({"id":ID})) + &say(1, "A 🐈");
    let compressed = home.log.with_extension("jsonl.zst");
    fs::rename(&home.log, &compressed)?;
    fs::write(
        &compressed,
        zstd::encode_all(format!("{first}{}", say(2, "B")).as_bytes(), 1)?,
    )?;
    let second = header(
        2,
        json!({"id":ID,"history_base":{"thread_id":ID,"end_byte_offset":first.len(),"end_ordinal_exclusive":2}}),
    ) + &say(3, "C");
    fs::write(&version, format!("{second}{}", say(4, "D")))?;
    let write = |base: &str, parent: &str, bytes: usize, n: u64| {
        fs::write(
            &fork,
            header(
                n,
                json!({"id":OTHER,"forked_from_id":parent,"forked_from_ordinal_exclusive":n,
        "history_base":{"thread_id":base,"end_byte_offset":bytes,"end_ordinal_exclusive":n}}),
            ) + &say(n + 1, "E"),
        )
    };
    write(revision, ID, second.len(), 4)?;
    let codex = open(home.folder.path())?.unwrap();
    let found = |id: &str| {
        codex
            .list()
            .unwrap()
            .into_iter()
            .find(|f| f.id.id == id)
            .unwrap()
    };
    let child = found(OTHER);
    let texts = |r: Reading| r.entries.into_iter().map(|e| e.text).collect::<Vec<_>>();
    assert_eq!(texts(codex.read(&found(ID), None)?), ["A 🐈", "B"]);
    assert_eq!(
        texts(codex.read(&found(revision), None)?),
        ["A 🐈", "C", "D"]
    );
    let saved = codex.read(&child, None)?;
    assert_eq!(texts(saved.clone()), ["A 🐈", "C", "E"]);
    File::options()
        .append(true)
        .open(&fork)?
        .write_all(say(6, "F").as_bytes())?;
    let updated = codex.read(&child, Some(&saved.read_up_to))?;
    assert!(updated.whole);
    assert_eq!(
        brief(&updated.entries),
        brief(&codex.read(&child, None)?.entries)
    );
    assert!(logs::verified_extension(
        &fork,
        &saved.read_up_to,
        &updated.read_up_to
    )?);
    assert_eq!(texts(updated), ["A 🐈", "C", "E", "F"]);
    fs::write(&version, second.replace("\"C\"", "\"X\""))?;
    let rewritten = codex.read(&child, None)?;
    assert!(!logs::verified_extension(
        &fork,
        &saved.read_up_to,
        &rewritten.read_up_to
    )?);
    fs::write(&version, format!("{second}{}", say(4, "D")))?;
    for (base, parent, bytes, n) in [
        (revision, ID, second.len() - 1, 4),
        (revision, ID, second.len(), 5),
        (revision, OTHER, second.len(), 4),
        (OTHER, OTHER, second.len(), 4),
        ("missing", ID, second.len(), 4),
    ] {
        write(base, parent, bytes, n)?;
        assert!(codex.read(&child, None).is_err());
    }
    Ok(())
}

#[test]
fn codex_preserves_native_message_ids_only_when_supplied() -> Result<()> {
    let home = Home::new(json!({}))?;
    let mut first = message("user", "Go");
    home.add("response_item", first.clone())?;
    first["id"] = "m".into();
    home.add("response_item", first)?;
    let entries = home.read(None)?.entries;
    assert_eq!(entries[0].native_id, None);
    assert_eq!(
        entries[1].native_id,
        Some(json!([format!("codex:{ID}"), "m", false, "message"]).to_string())
    );
    Ok(())
}

#[test]
fn fork_replays_interrupted_writes_only_when_retried() -> Result<()> {
    let home = Home::new(json!({}))?;
    let fork = home
        .log
        .with_file_name(format!("rollout-date-{OTHER}.jsonl"));
    let header = json!({"ordinal":0,"type":"session_meta","payload":{"id":ID}});
    let record = format!(
        r#"{{"timestamp":"2026-12-01T10:00:03Z","ordinal":1,"type":"response_item","payload":{}}}"#,
        message("user", "Inherited question")
    );
    let first = record.replace("03Z", "01Z");
    let first = &first[..first.find("question").unwrap()];
    let second = &record[..record.len() - 3];
    let write = |body: &str| -> Result<()> {
        let base = format!("{header}\n{body}\n");
        fs::write(&home.log, format!("{base}{record}\n"))?;
        let child = json!({"ordinal":2,"type":"session_meta","payload":{"id":OTHER,
            "forked_from_id":ID,"history_base":{"thread_id":ID,"end_byte_offset":base.len(),"end_ordinal_exclusive":2}}});
        let reply =
            json!({"ordinal":3,"type":"response_item","payload":message("assistant","Reply")});
        fs::write(&fork, format!("{child}\n{reply}\n"))?;
        Ok(())
    };
    write(&format!("{first}\n{second}\n{record}"))?;
    let codex = open(home.folder.path())?.unwrap();
    let child = codex
        .list()?
        .into_iter()
        .find(|f| f.id.id == OTHER)
        .unwrap();
    let saved = codex.read(&child, None)?;
    assert_eq!(saved.lines, Some(6));
    assert_eq!(saved.entries.len(), 4);
    assert_eq!(
        saved.entries[0].text,
        format!("{}\n{}", logs::CUT_OFF, first.trim_end())
    );
    assert_eq!(
        saved.entries[1].text,
        format!("{}\n{second}", logs::CUT_OFF)
    );
    assert_eq!(saved.entries[2].text, "Inherited question");
    assert!(saved.entries[2].reference.ends_with(".L4"));
    assert_eq!(saved.entries[3].text, "Reply");
    assert!(saved.entries[3].reference.ends_with(".L6"));
    let glued = first.replace("Inherited", "Another");
    write(&format!("{glued}{record}"))?;
    let joined = codex.read(&child, None)?;
    assert_eq!(joined.lines, Some(4));
    assert_eq!(
        joined.entries[0].text,
        format!("{}\n{glued}", logs::CUT_OFF)
    );
    assert_eq!(joined.entries[1].text, "Inherited question");
    assert!(joined.entries[1].reference.ends_with(".L2"));

    let short = &record[..25];
    write(&format!("{{\n{short}\n{first}\n{second}\n{record}"))?;
    let retried = codex.read(&child, None)?;
    assert_eq!(retried.lines, Some(8));
    assert_eq!(retried.entries[0].text, format!("{}\n{{", logs::CUT_OFF));
    assert_eq!(
        retried.entries[1].text,
        format!("{}\n{short}", logs::CUT_OFF)
    );
    assert_eq!(retried.entries[4].text, "Inherited question");
    assert!(retried.entries[5].reference.ends_with(".L8"));
    for body in [
        format!(
            "{}\n{second}\n{record}",
            first.replace("Inherited", "Different")
        ),
        format!("damaged\n{record}"),
        format!("{}\n{record}", short.replace("2026", "2025")),
        format!("{first}\n{}", record.replace("Inherited ", "Inherited")),
        record.replace("\"ordinal\":1", "\"ordinal\":2"),
        format!("{record}\n{first}"),
        format!(
            "{first}\n{}",
            record.replace("\"ordinal\":1", "\"ordinal\":2")
        ),
    ] {
        write(&body)?;
        assert!(codex.read(&child, None).is_err(), "{body}");
    }
    Ok(())
}

#[test]
fn a_parent_proves_a_fork_only_at_its_exact_end() {
    let saved = |next| json!({"byte":80, "open":false, "state":{"next_ordinal":next}});
    assert!(matches_boundary(&saved(json!(2)), 2, 80));
    assert!(!matches_boundary(&saved(json!(2)), 3, 80));
    assert!(!matches_boundary(&saved(json!(2)), 2, 100));
    assert!(!matches_boundary(&saved(json!(null)), 2, 80));
    let mut open = saved(json!(2));
    open["open"] = json!(true);
    assert!(!matches_boundary(&open, 2, 80));
}
