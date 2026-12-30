use super::*;

pub(super) fn pair() -> Result<World> {
    let w = World::new()?;
    w.thread("root", None, json!({}))?;
    w.thread(
        "side",
        Some("root"),
        json!({
            "lineage":{"parentThreadId":"root","relationshipToParent":"fork","sideChat":true},
            "settledOverride":null,"settledAt":null
        }),
    )?;
    Ok(w)
}

#[test]
fn cascade_finishes_shared_logs() -> Result<()> {
    let w = pair()?;
    w.ran("root", "codex", CODEX)?;
    w.ran("side", "codex", FORK)?;
    let base = w.rollout(CODEX, None)?;
    let fork = w.rollout(FORK, Some(CODEX))?;
    w.save()?;
    assert_eq!(
        report(&w.home(), &Reader::open(&w.db())?, DUE, None)?
            .deleted
            .len(),
        1
    );
    let d = w.clean(DUE)?;
    assert!(!base.exists() && !fork.exists(), "{d:?}");
    assert!(w.clean(DUE)?.deleted.is_empty());
    Ok(())
}

#[test]
fn a_new_side_chat_holds_the_parent_until_the_next_save() -> Result<()> {
    let w = World::new()?;
    w.thread("root", None, json!({}))?;
    w.save()?;
    w.thread(
        "side",
        Some("root"),
        json!({"lineage":{"parentThreadId":"root","relationshipToParent":"fork","sideChat":true}}),
    )?;
    let d = report(&w.home(), &Reader::open(&w.db())?, DUE, None)?;
    assert!(d.deleted.is_empty(), "{d:?}");
    assert_eq!(d.kept.get(&Keep::TakesOthers), Some(&1), "{d:?}");
    w.save()?;
    let retry = report(&w.home(), &Reader::open(&w.db())?, DUE, None)?;
    assert_eq!(retry.deleted.len(), 1, "{retry:?}");
    assert_eq!(retry.deleted[0].chats, 2, "{retry:?}");
    assert!(!retry.kept.contains_key(&Keep::TakesOthers), "{retry:?}");
    Ok(())
}

#[test]
fn ordinary_fork_transfer_does_not_cascade() -> Result<()> {
    let w = World::new()?;
    w.thread("root", None, json!({}))?;
    w.thread(
        "fork",
        Some("root"),
        json!({"lineage":{"parentThreadId":"root","relationshipToParent":"fork","sideChat":false}}),
    )?;
    w.t3.execute(
        "INSERT INTO orchestration_v2_projection_context_transfers
         (source_thread_id, target_thread_id, type) VALUES ('root', 'fork', 'fork')",
        [],
    )?;
    let there = list_readable(&extract::open(&w.home())?);
    let deleters = delete::open(&w.home());
    let t3 = deleters.iter().find(|d| d.store() == App::T3).unwrap();
    assert_eq!(
        t3.deleted_together_with("root", &there)?,
        [SourceId::new(App::T3, "root")]
    );
    Ok(())
}

#[test]
fn direct_side_transfer_under_another_parent_blocks_deletion() -> Result<()> {
    for side in [json!(true), json!(1)] {
        let w = World::new()?;
        w.thread("root", None, json!({}))?;
        w.thread(
            "target",
            Some("open"),
            json!({
                "lineage":{"parentThreadId":"open","relationshipToParent":"fork","sideChat":side},
                "pinnedAt":date(20)
            }),
        )?;
        w.t3.execute(
            "INSERT INTO orchestration_v2_projection_context_transfers
             (source_thread_id, target_thread_id, type) VALUES ('root', 'target', 'fork')",
            [],
        )?;
        w.save()?;
        let preview = report(&w.home(), &Reader::open(&w.db())?, DUE, None)?;
        assert_eq!(
            preview.kept.get(&Keep::TakesOthers),
            Some(&1),
            "{side} {preview:?}"
        );
        let d = w.clean(DUE)?;
        assert_eq!(d.kept.get(&Keep::TakesOthers), Some(&1), "{side} {d:?}");
        let remaining = w.originals()?;
        assert!(remaining.contains("t3:root"), "{side} {d:?}");
        assert!(remaining.contains("t3:target"), "{side} {d:?}");
    }
    Ok(())
}

#[test]
fn a_side_without_its_thread_goes_only_if_the_records_of_its_deletion_agree() -> Result<()> {
    for case in [
        "match",
        "settled by itself",
        "unchecked",
        "different time",
        "wrong parent",
        "fork",
        "reopened",
        "other run",
        "never recorded as a side",
    ] {
        let recovers = ["match", "settled by itself", "other run"].contains(&case);
        let w = pair()?;
        w.ran("side", "codex", FORK)?;
        let fork = w.rollout(FORK, None)?;
        if case == "settled by itself" {
            w.t3.execute(
                "INSERT INTO orchestration_command_receipts VALUES
                 ('c', 'thread', 'root', 'thread.auto-settle', '2026-12-01T12:00:00.000Z', 'accepted')",
                [],
            )?;
        }
        match case {
            "never recorded as a side" => w.save()?,
            _ => drop(w.clean(FINISHED)?),
        }
        {
            let mut db = Writer::open(&w.db())?;
            for id in ["root", "side"] {
                let source = SourceId::new(App::T3, id);
                if case != "unchecked" || id != "side" {
                    db.mark_checked(&source, DUE)?;
                }
                db.mark_gone(
                    &source,
                    if case == "other run" && id == "side" {
                        DUE + 1
                    } else {
                        DUE
                    },
                )?;
            }
        }
        w.t3.execute(
            "UPDATE orchestration_v2_projection_threads SET deleted_at='2026-12-08T11:00:00Z' WHERE thread_id IN ('root','side')",
            [],
        )?;
        match case {
            "wrong parent" => w.set("side", json!({"lineage":{"parentThreadId":"other"}}))?,
            "fork" => w.set("side", json!({"lineage":{"sideChat":false}}))?,
            "reopened" => w.set("root", json!({"unsettledAt":"2026-12-02T11:00:00Z"}))?,
            "different time" => {
                w.t3.execute("UPDATE orchestration_v2_projection_threads SET deleted_at='2026-12-09T11:00:00Z' WHERE thread_id='side'",[])?;
            }
            _ => {}
        }
        let preview = report(&w.home(), &Reader::open(&w.db())?, DUE + DAY, None)?;
        assert_eq!(!preview.deleted.is_empty(), recovers, "{case} {preview:?}");
        let d = w.clean(DUE + DAY)?;
        assert_eq!(!fork.exists(), recovers, "{case} {d:?}");
    }
    Ok(())
}

#[test]
fn shared_side_and_delegates_resume_after_each_native_deletion() -> Result<()> {
    let unaffected = World::new()?.originals()?;
    for depth in [1, 2] {
        for edit in [None, Some("Which fork contains the fix?")] {
            let deletions = clean_family(depth, edit, None, &unaffected)?;
            assert!(deletions > 0);
            for stop in 1..=deletions {
                clean_family(depth, edit, Some(stop), &unaffected)?;
            }
        }
    }
    Ok(())
}

fn clean_family(
    depth: usize,
    edit: Option<&str>,
    stop: Option<usize>,
    unaffected: &BTreeSet<String>,
) -> Result<usize> {
    let case = format!("fork depth {depth}, edit {edit:?}, stop {stop:?}");
    let w = pair()?;
    w.ran("root", "codex", CODEX)?;
    w.ran("side", "codex", FORK)?;
    w.rollout(CODEX, None)?;
    w.rollout(FORK, Some(CODEX))?;
    w.thread("worker", Some("side"), json!({}))?;
    if depth == 2 {
        w.ran("worker", "codex", TIP)?;
        w.rollout(TIP, Some(FORK))?;
    }
    w.thread("nested", Some("worker"), json!({"pinnedAt":date(20)}))?;
    w.ran("nested", "claudeAgent", CLAUDE)?;
    w.claude_log(CLAUDE, &["nested response"])?;
    w.save()?;
    let side = format!("codex:{FORK} t3:side");
    fn texts(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.text.as_str()).collect()
    }
    if let Some(question) = edit {
        assert_eq!(texts(&w.saved()?[&side].1), ["Asked in side"], "{case}");
        assert_eq!(
            w.t3.execute(
                "UPDATE orchestration_v2_projection_messages
                 SET payload_json=json_set(payload_json,'$.text',?1), updated_at=?2
                 WHERE thread_id='side'",
                (question, date(30)),
            )?,
            1,
            "{case}"
        );
    }
    let all = w.originals()?;
    let pinned = w.clean(DUE)?;
    assert!(
        pinned.deleted.is_empty() && pinned.failed.is_empty(),
        "{case} {pinned:?}"
    );
    assert_eq!(w.originals()?, all, "{case}");
    w.set("nested", json!({"pinnedAt":null}))?;
    let preview = report(&w.home(), &Reader::open(&w.db())?, DUE, None)?;
    assert!(preview.failed.is_empty(), "{case} {preview:?}");
    assert_eq!(preview.deleted.len(), 1, "{case} {preview:?}");
    assert_eq!(preview.deleted[0].chats, 4, "{case} {preview:?}");
    assert_eq!(w.originals()?, all, "{case}");
    let mut expected = w.saved()?;
    assert_eq!(
        texts(&expected[&side].1),
        [edit.unwrap_or("Asked in side")],
        "{case}"
    );
    if depth == 2 {
        assert_eq!(
            texts(&expected[&format!("codex:{TIP} t3:worker")].1),
            ["Asked in worker"],
            "{case}"
        );
    }
    let steps = Rc::new(Cell::new(0));
    let seen = steps.clone();
    let deleters = around(&w, move |step| {
        if step.starts_with("after ") && step.contains(':') {
            seen.set(seen.get() + 1);
            if Some(seen.get()) == stop {
                std::panic::panic_any(("interrupted after", seen.get()));
            }
        }
    });
    let result = catch_unwind(AssertUnwindSafe(|| w.clean_with(DUE, deleters)));
    let done = if let Some(stop) = stop {
        let error = result.expect_err("expected a simulated interruption");
        assert_eq!(
            error.downcast_ref(),
            Some(&("interrupted after", stop)),
            "{case}"
        );
        w.clean(DUE + DAY)?
    } else {
        result.unwrap()?
    };
    assert!(done.failed.is_empty(), "{case} {done:?}");
    assert_eq!(&w.originals()?, unaffected, "{case}");
    for (sources, (gone, _)) in &mut expected {
        *gone = !unaffected.contains(sources);
    }
    assert_eq!(w.saved()?, expected, "{case}");
    let retry = w.clean(DUE + DAY)?;
    assert!(
        retry.deleted.is_empty() && retry.failed.is_empty(),
        "{case} {retry:?}"
    );
    assert_eq!(w.saved()?, expected, "{case} after retry");
    Ok(steps.get())
}

#[test]
fn old_finish_does_not_survive_lineage_changes() -> Result<()> {
    for case in [
        "reopen", "reparent", "detach", "fork", "delegate", "missing",
    ] {
        let w = pair()?;
        w.ran("side", "codex", FORK)?;
        let fork = w.rollout(FORK, None)?;
        w.clean(FINISHED)?;
        match case {
            "reopen" => w.set("root", json!({"unsettledAt":"2026-12-02T11:00:00Z"}))?,
            "reparent" => w.set("side", json!({"lineage":{"parentThreadId":"open"}}))?,
            "detach" => w.set("side", json!({"lineage":null}))?,
            "fork" => w.set("side", json!({"lineage":{"sideChat":false}}))?,
            "delegate" => w.set(
                "side",
                json!({"lineage":{"sideChat":false,"relationshipToParent":"subagent"}}),
            )?,
            "missing" => {
                w.t3.execute("UPDATE orchestration_v2_projection_threads SET deleted_at='2026-12-08T11:00:00Z' WHERE thread_id IN ('root','side')",[])?;
            }
            _ => unreachable!(),
        }
        let d = w.clean(DUE)?;
        assert!(fork.exists(), "{case} {d:?}");
    }
    Ok(())
}

#[test]
fn two_threads_sharing_a_log_wait_for_the_later_settlement() -> Result<()> {
    let w = World::new()?;
    w.thread("a", None, json!({}))?;
    w.thread("b", None, json!({"settledAt":"2026-12-01T12:00:00.000Z"}))?;
    for id in ["a", "b"] {
        w.ran(id, "codex", CODEX)?;
    }
    let log = w.rollout(CODEX, None)?;
    w.clean(DUE)?;
    assert!(log.exists());
    let done = w.clean(DUE + DAY)?;
    assert!(!log.exists(), "{done:?}");
    Ok(())
}

#[test]
fn a_live_descendant_below_a_deleted_side_blocks_the_root() -> Result<()> {
    let w = pair()?;
    w.t3.execute("UPDATE orchestration_v2_projection_threads SET deleted_at='2026-12-08T11:00:00Z' WHERE thread_id='side'",[])?;
    w.save()?;
    w.thread(
        "nested",
        Some("side"),
        json!({"lineage":{"parentThreadId":"side","relationshipToParent":"fork","sideChat":true}}),
    )?;
    let preview = report(&w.home(), &Reader::open(&w.db())?, DUE, None)?;
    assert!(preview.deleted.is_empty(), "{preview:?}");
    Ok(())
}

#[test]
fn nested_sides_require_the_entire_deleted_chain() -> Result<()> {
    for changed in [false, true] {
        let w = pair()?;
        w.thread(
            "nested",
            Some("side"),
            json!({
            "lineage":{"parentThreadId":"side","relationshipToParent":"fork","sideChat":true},
            "settledOverride":null,"settledAt":null}),
        )?;
        w.ran("nested", "codex", FORK)?;
        let fork = w.rollout(FORK, None)?;
        w.t3.execute_batch("CREATE TEMP TABLE original AS SELECT * FROM orchestration_v2_projection_threads WHERE thread_id != 'open'")?;
        let deleters = around(&w, |step| {
            assert!(!step.starts_with("before codex:"), "stopped")
        });
        assert!(catch_unwind(AssertUnwindSafe(|| w.clean_with(DUE, deleters))).is_err());
        w.t3.execute_batch("INSERT INTO orchestration_v2_projection_threads SELECT * FROM original;
            UPDATE orchestration_v2_projection_threads SET deleted_at='2026-12-08T11:00:00Z' WHERE thread_id != 'open'")?;
        if changed {
            w.set("root", json!({"unsettledAt":"2026-12-02T11:00:00Z"}))?;
        }
        let done = w.clean(DUE + DAY)?;
        assert_eq!(fork.exists(), changed, "{done:?}");
    }
    Ok(())
}
