use super::*;

fn request(path: &Path, message: Value, linked: bool) -> Result<()> {
    let hash = "a1".repeat(32);
    let blob = json!({"type":"api-request-blob","hash":hash,"message":message,"sessionId":CLAUDE});
    append(path, &format!("{blob}\n"))?;
    if linked {
        let request = json!({"type":"api-request","sessionId":CLAUDE,"shapeHash":"shape","requestDigest":"digest","id":"request","tail":[hash]});
        append(path, &format!("{request}\n"))?;
    }
    Ok(())
}

fn orchard(world: &World, saved: &str, tool_id: &str) -> Result<PathBuf> {
    world.thread("orchard", None, json!({}))?;
    world.ran("orchard", "claudeAgent", CLAUDE)?;
    world.t3.execute(
        "INSERT INTO orchestration_v2_projection_messages VALUES ('reply','orchard','assistant',?1,?1,?2,NULL)",
        (date(2), json!({"text":saved,"createdBy":"agent"}).to_string()),
    )?;
    for (ordinal, kind, id, extra) in [
        (
            2,
            "assistant_message",
            "msg_pear",
            json!({"messageId":"reply"}),
        ),
        (
            3,
            "command_execution",
            tool_id,
            json!({"input":"echo fruit"}),
        ),
    ] {
        let item = with(
            json!({"nativeItemRef":{"driver":"claudeAgent","nativeId":id}}),
            extra,
        );
        world.t3.execute(
            "INSERT INTO orchestration_v2_projection_turn_items VALUES (?1,'orchard','orchard'||?2,?3,?4,'completed',?5,?6,NULL)",
            (id,CLAUDE,ordinal,kind,date(ordinal),item.to_string()),
        )?;
    }
    world.claude_log(CLAUDE, &["Pick a fruit"])
}

fn reply(text: &str) -> Value {
    json!({"role":"assistant","content":[
        {"type":"thinking","thinking":"Consider fruit","signature":"signed"},
        {"type":"text","text":text},
        {"type":"tool_use","name":"Bash","input":{"command":"echo fruit","timeout":500},"id":"pick"}
    ]})
}

#[test]
fn only_the_t3_reply_survives_provider_cleanup() -> Result<()> {
    for linked in [true, false] {
        let world = World::new()?;
        let path = orchard(&world, "A pear.", "other")?;
        request(&path, reply("An outbound copy only."), linked)?;
        append(&path, &claude_lines(&["What about apples?"]))?;
        world.save()?;
        let preview = report(&world.home(), &Reader::open(&world.db())?, DUE, None)?;
        assert_eq!(preview.deleted.len(), 1, "{preview:?}");
        let done = world.clean(DUE)?;
        assert_eq!(done.deleted.len(), 1, "{done:?}");
        assert!(!path.exists());
        let saved = world.saved()?;
        let contains = |text: &str| saved.values().flat_map(|(_, v)| v).any(|e| e.text == text);
        assert!(
            contains("A pear.") && !contains("Pick a fruit") && !contains("What about apples?")
        );
        assert!(!contains("An outbound copy only."));
    }
    Ok(())
}

#[test]
fn a_tool_call_after_the_last_check_keeps_the_log() -> Result<()> {
    let world = World::new()?;
    let path = orchard(&world, "A pear.", "other")?;
    let log = path.clone();
    let deleters = around(&world, move |step| {
        if step == "after t3:orchard" {
            let call = json!({ "type": "assistant", "timestamp": date(9), "message": {
                "role": "assistant", "content": [{ "type": "tool_use", "id": "late", "name": "Bash",
                    "input": { "command": "ls" } }] } });
            append(&log, &format!("{call}\n")).unwrap();
        }
    });
    let done = world.clean_with(DUE, deleters)?;
    assert_eq!(done.kept.get(&Keep::News), Some(&1), "{done:?}");
    assert!(path.exists());
    Ok(())
}
