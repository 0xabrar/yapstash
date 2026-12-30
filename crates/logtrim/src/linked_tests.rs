use super::*;

#[derive(Clone, Copy, Debug)]
enum Link {
    New,
    Side(usize),
    Delegate(usize),
    Fork(usize),
}

use Link::*;

fn links(n: usize) -> impl Iterator<Item = Link> {
    std::iter::once(New).chain((0..n).flat_map(|p| [Side(p), Delegate(p), Fork(p)]))
}

const IDS: [&str; 4] = ["a", "b", "c", "d"];

fn tree(edges: &[Link]) -> Result<World> {
    let w = World::new()?;
    let tx = w.t3.unchecked_transaction()?;
    for (id, link) in IDS.iter().zip(edges) {
        w.thread(id, None, json!({}))?;
        if matches!(link, Side(_)) {
            set_state(&w, id, Open)?;
        }
    }
    link_threads(&w, edges)?;
    tx.commit()?;
    Ok(w)
}

fn link_threads(w: &World, edges: &[Link]) -> Result<()> {
    let mut roots = IDS;
    for (n, &edge) in edges.iter().enumerate() {
        let id = IDS[n];
        let (parent, kind) = match edge {
            New => (None, None),
            Side(p) | Fork(p) => (Some(p), Some("fork")),
            Delegate(p) => (Some(p), Some("subagent")),
        };
        if let Some(p) = parent {
            roots[n] = roots[p];
        }
        let lineage = json!({"parentThreadId":parent.map(|p| IDS[p]),
                                 "relationshipToParent":kind,"rootThreadId":roots[n],
                                 "sideChat":matches!(edge, Side(_)).then_some(true)});
        w.set(id, json!({"lineage":lineage}))?;
        if let Side(p) | Fork(p) = edge {
            w.t3.execute(
                "INSERT INTO orchestration_v2_projection_context_transfers
                 (source_thread_id, target_thread_id, type) VALUES (?1, ?2, 'fork')",
                [IDS[p], id],
            )?;
        }
    }
    Ok(())
}

fn follows(edges: &[Link], mut at: usize, root: usize) -> bool {
    while at != root {
        match edges[at] {
            Side(p) | Delegate(p) => at = p,
            New | Fork(_) => return false,
        }
    }
    true
}

#[test]
fn every_four_thread_cascade_matches_t3() -> Result<()> {
    let w = tree(&[New; 4])?;
    let there = list_readable(&extract::open(&w.home())?);
    let t3 = delete::open_for_report(&w.home())
        .into_iter()
        .find(|d| d.store() == App::T3)
        .unwrap();
    let mut checked = 0;
    for b in links(1) {
        for c in links(2) {
            for d in links(3) {
                let edges = [New, b, c, d];
                let tx = w.t3.unchecked_transaction()?;
                tx.execute(
                    "DELETE FROM orchestration_v2_projection_context_transfers",
                    [],
                )?;
                link_threads(&w, &edges)?;
                tx.commit()?;
                for (root, id) in IDS.iter().enumerate() {
                    let expected: BTreeSet<_> = IDS
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| follows(&edges, *i, root))
                        .map(|(_, name)| name.to_string())
                        .collect();
                    let actual: BTreeSet<_> = t3
                        .deleted_together_with(id, &there)?
                        .into_iter()
                        .map(|s| s.id)
                        .collect();
                    assert_eq!(actual, expected, "{edges:?}, deleting {id}");
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 1120);
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Open,
    Waiting,
    Due,
    Pinned,
}

use State::*;

fn set_state(w: &World, id: &str, state: State) -> Result<()> {
    w.set(
        id,
        match state {
            Open => json!({"settledOverride":null,"settledAt":null}),
            Waiting => json!({"settledAt":"2026-12-01T11:00:00.001Z"}),
            Due => json!({}),
            Pinned => json!({"pinnedAt":date(20)}),
        },
    )
}

#[test]
fn an_independent_thread_does_not_hold_the_main_chat() -> Result<()> {
    readiness_matrix(New)
}

#[test]
fn a_fork_waits_with_the_group_and_needs_its_own_request() -> Result<()> {
    readiness_matrix(Fork(1))
}

#[test]
fn a_delegate_waits_with_the_group_and_follows_the_main_delete() -> Result<()> {
    readiness_matrix(Delegate(1))
}

fn readiness_matrix(third: Link) -> Result<()> {
    let states = [Open, Waiting, Due, Pinned];
    for main in states {
        for child in states {
            for side_pinned in [false, true] {
                verify_readiness(third, main, child, side_pinned)?;
            }
        }
    }
    Ok(())
}

fn verify_readiness(third: Link, main: State, child: State, side_pinned: bool) -> Result<()> {
    let case = (third, main, child, side_pinned);
    let w = tree(&[New, Side(0), third])?;
    set_state(&w, "a", main)?;
    set_state(&w, "c", child)?;
    if side_pinned {
        set_state(&w, "b", Pinned)?;
    }
    w.save()?;
    let mut expected = w.originals()?;
    let mut saved = w.saved()?;
    let independent = matches!(third, New);
    let remove_main = main == Due && !side_pinned && (independent || child == Due);
    let remove_child = if independent {
        child == Due
    } else {
        remove_main
    };
    let mut commands = BTreeSet::new();
    if remove_main {
        commands.insert("before t3:a".to_owned());
    }
    if remove_child && !matches!(third, Delegate(_)) {
        commands.insert("before t3:c".to_owned());
    }
    let mut count = 0;
    for (id, remove) in [("a", remove_main), ("b", remove_main), ("c", remove_child)] {
        if remove {
            let key = format!("t3:{id}");
            assert!(expected.remove(&key));
            saved.get_mut(&key).unwrap().0 = true;
            count += 1;
        }
    }
    let preview = report(&w.home(), &Reader::open(&w.db())?, DUE, None)?;
    assert!(preview.failed.is_empty(), "{case:?} {preview:?}");
    assert_eq!(
        preview.deleted.iter().map(|d| d.chats).sum::<usize>(),
        count,
        "{case:?}"
    );
    let sent = Rc::new(RefCell::new(BTreeSet::new()));
    let seen = sent.clone();
    let deleters = around(&w, move |step| {
        if step.starts_with("before t3:") {
            assert!(seen.borrow_mut().insert(step.to_owned()), "{case:?} {step}");
        }
    });
    let result = w.clean_with(DUE, deleters)?;
    assert!(result.failed.is_empty(), "{case:?} {result:?}");
    assert_eq!(*sent.borrow(), commands, "{case:?}");
    assert_eq!(w.originals()?, expected, "{case:?}");
    assert_eq!(w.saved()?, saved, "{case:?}");
    Ok(())
}

#[test]
fn a_fork_held_between_requests_survives_with_its_delegate() -> Result<()> {
    for (state, reason) in [
        (Open, Keep::OpenInT3),
        (Pinned, Keep::Pinned),
        (Waiting, Keep::Waiting),
    ] {
        let w = Rc::new(tree(&[New, Side(0), Fork(1), Delegate(2)])?);
        w.save()?;
        let during = w.clone();
        let deleters = around(&w, move |step| {
            if step == "after t3:a" {
                set_state(&during, "c", state).unwrap();
            }
        });
        let done = w.clean_with(DUE, deleters)?;
        assert!(done.failed.is_empty(), "{state:?} {done:?}");
        assert!(done.kept.contains_key(&reason), "{state:?} {done:?}");
        let left = w.originals()?;
        assert!(!left.contains("t3:a") && !left.contains("t3:b"));
        assert!(left.contains("t3:c") && left.contains("t3:d"));
    }
    Ok(())
}

#[test]
fn an_unreadable_transfer_table_explains_why_the_thread_stays() -> Result<()> {
    let w = tree(&[New])?;
    w.save()?;
    w.t3.execute(
        "ALTER TABLE orchestration_v2_projection_context_transfers RENAME COLUMN type TO other",
        [],
    )?;
    for result in [
        report(&w.home(), &Reader::open(&w.db())?, DUE, None)?,
        w.clean(DUE)?,
    ] {
        assert_eq!(result.kept.get(&Keep::Unreadable), Some(&1));
        assert!(
            result.failed.iter().any(|e| e.contains("no such column")),
            "{result:?}"
        );
    }
    assert!(w.originals()?.contains("t3:a"));
    Ok(())
}

#[test]
fn a_stop_between_t3_requests_keeps_a_reopened_fork_and_the_saved_history() -> Result<()> {
    for reopen in [false, true] {
        let w = tree(&[New, Side(0), Fork(1), Delegate(2)])?;
        w.save()?;
        let mut saved = w.saved()?;
        let deleters = around(&w, |step| {
            if step == "after t3:a" {
                std::panic::panic_any("after main");
            }
        });
        let stop = catch_unwind(AssertUnwindSafe(|| w.clean_with(DUE, deleters))).unwrap_err();
        assert_eq!(stop.downcast_ref::<&str>(), Some(&"after main"));
        let mut left = w.originals()?;
        for id in ["t3:a", "t3:b"] {
            assert!(!left.contains(id));
            saved.get_mut(id).unwrap().0 = true;
        }
        for id in ["t3:c", "t3:d"] {
            assert!(left.contains(id));
            if !reopen {
                left.remove(id);
                saved.get_mut(id).unwrap().0 = true;
            }
        }
        if reopen {
            set_state(&w, "c", Open)?;
        }
        for now in [DUE + DAY, DUE + 2 * DAY] {
            let done = w.clean(now)?;
            assert!(done.failed.is_empty(), "{done:?}");
            assert_eq!(w.originals()?, left, "{reopen}");
            assert_eq!(w.saved()?, saved, "{reopen}");
        }
    }
    Ok(())
}
