use super::*;

fn spawn(shared: bool, text: &str, id: &str) -> Result<(World, PathBuf, PathBuf)> {
    let (w, fork, child) = unsaved_spawn(shared, text, id)?;
    w.save()?;
    Ok((w, fork, child))
}

fn unsaved_spawn(shared: bool, text: &str, id: &str) -> Result<(World, PathBuf, PathBuf)> {
    let w = World::new()?;
    w.settled_rollout(CODEX, None)?;
    w.thread("parent", None, json!({}))?;
    w.ran("parent", "codex", FORK)?;
    let fork = w.rollout(FORK, shared.then_some(CODEX))?;
    set_reply_id(&fork, "m1")?;
    let child = spawn_copy(&w, FORK, TIP, text, id)?;
    Ok((w, fork, child))
}

pub(super) fn set_reply_id(path: &Path, id: &str) -> Result<()> {
    let log = fs::read_to_string(path)?;
    let (meta, message) = log.trim_end().split_once('\n').unwrap();
    let mut reply: Value = serde_json::from_str(message)?;
    reply["payload"]["id"] = json!(id);
    fs::write(path, format!("{meta}\n{reply}\n"))?;
    Ok(())
}

fn spawn_copy(w: &World, parent: &str, child: &str, text: &str, id: &str) -> Result<PathBuf> {
    let path = w.codex_log(child, &[text, "child"], true)?;
    let mut log = String::new();
    for (at, line) in fs::read_to_string(&path)?.lines().enumerate() {
        let mut line: Value = serde_json::from_str(line)?;
        line["ordinal"] = json!(at);
        if at == 0 {
            line["payload"] = with(
                line["payload"].clone(),
                json!({
                    "forked_from_id": parent, "parent_thread_id": parent,
                    "thread_source": "subagent", "subagent_history_start_ordinal": 2
                }),
            );
        } else {
            line["payload"]["id"] = json!(if at == 1 { id } else { "m2" });
        }
        log += &format!("{line}\n");
    }
    fs::write(&path, log)?;
    w.spawned(parent, child)?;
    Ok(path)
}

#[test]
fn a_copy_can_use_a_fork_with_an_archived_codex_base() -> Result<()> {
    let (w, fork) = archived_codex_base()?;
    let child = spawn_copy(&w, FORK, TIP, FORK, "m1")?;
    let done = w.clean(DUE)?;
    assert!(!fork.exists() && !child.exists(), "{done:?}");
    Ok(())
}

#[test]
fn provider_edits_do_not_block_owned_forks() -> Result<()> {
    let (w, fork, child) = spawn(false, "edited", "m1")?;
    w.save()?;
    let saved = w.saved()?;
    assert!(!saved
        .values()
        .flat_map(|s| &s.1)
        .any(|e| e.text == "edited" && e.copied_from.is_none()));
    w.clean(DUE)?;
    assert!(!child.exists() && !fork.exists());
    Ok(())
}

#[test]
fn unchanged_shared_history_allows_cleanup() -> Result<()> {
    let (w, fork, child) = spawn(true, FORK, "m1")?;
    assert_eq!(
        w.saved()?
            .values()
            .flat_map(|s| &s.1)
            .filter(|e| e.text == FORK)
            .count(),
        0
    );
    let done = w.clean(DUE)?;
    assert!(!child.exists() && !fork.exists(), "{done:?}");
    Ok(())
}

#[test]
fn copied_user_prompt_is_a_brief_in_the_child() -> Result<()> {
    let (w, fork, child) = unsaved_spawn(true, FORK, "m1")?;
    for path in [&fork, &child] {
        let log = fs::read_to_string(path)?
            .replace("assistant", "user")
            .replace("output_text", "input_text");
        fs::write(path, log)?;
    }
    w.save()?;
    let saved = w.saved()?;
    assert!(saved[&format!("codex:{TIP}")]
        .1
        .iter()
        .all(|e| e.text != FORK));
    let done = w.clean(DUE)?;
    assert!(!child.exists() && !fork.exists(), "{done:?}");
    Ok(())
}

#[test]
fn matching_replies_use_only_the_t3_reference() -> Result<()> {
    let (w, _, _) = spawn(false, FORK, "m1")?;
    let message = json!({"text":FORK, "nativeItemRef":{"driver":"codex","nativeId":"m1"}});
    w.t3.execute(
        "INSERT INTO orchestration_v2_projection_messages
         VALUES ('reply','parent','assistant',?1,?1,?2,NULL)",
        (date(2), message.to_string()),
    )?;
    w.save()?;
    let saved = w.saved()?;
    let replies: Vec<_> = saved
        .values()
        .flat_map(|s| &s.1)
        .filter(|e| e.text == FORK)
        .collect();
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert!(replies[0].same_as.is_empty());
    assert!(replies[0].reference.starts_with("t3:parent."));
    Ok(())
}
