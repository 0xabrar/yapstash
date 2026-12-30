mod priority;

use anyhow::Result;
use rusqlite::Connection;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use store::{
    App, ChatKind, Details, Entry, EntryKind, Filter, Finished, FinishedHow, Original, Pattern,
    Reader, Save, SourceId, Text, Tokens, Who, Writer,
};
use tempfile::TempDir;

struct Lab {
    _dir: TempDir,
    path: PathBuf,
}
fn lab() -> Lab {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data/chats.db");
    Lab { _dir: dir, path }
}

fn log(id: &str) -> SourceId {
    SourceId::new(App::Claude, id)
}
fn original(id: &SourceId, read_up_to: &str) -> Original {
    Original {
        id: id.clone(),
        location: format!("/logs/{}.jsonl", id.id),
        read_up_to: read_up_to.into(),
        tokens: Tokens::default(),
    }
}
fn details() -> Details {
    Details {
        app: App::Claude,
        kind: ChatKind::Main,
        started_by: None,
        git: Default::default(),
        title: Some("Maps".into()),
        project: Some("/work/maps".into()),
        provider: Some("claude".into()),
        model: None,
        finished: None,
        tokens: Tokens::default(),
    }
}
fn entry(source: &SourceId, n: usize, text: impl Into<String>) -> Entry {
    Entry {
        reference: format!("{source}.L{n}"),
        time: 1000 * n as i64,
        who: if n.is_multiple_of(2) {
            Who::Agent
        } else {
            Who::Human
        },
        to: None,
        kind: EntryKind::Message,
        text: text.into(),
        queued: false,
        copied_from: None,
        native_id: None,
        same_as: vec![],
    }
}
fn save(db: &mut Writer, chat: Option<i64>, source: &SourceId, text: Text) -> Result<i64> {
    db.save(&Save {
        chat,
        details: &details(),
        originals: &[original(source, "here")],
        text,
        active: Default::default(),
    })
}

#[test]
fn a_search_worker_sees_t3_links_committed_before_the_save_finishes() -> Result<()> {
    let lab = lab();
    let mut db = Writer::open(&lab.path)?;
    let provider = log("one");
    let chat = save(
        &mut db,
        None,
        &provider,
        Text::Append(&[entry(&provider, 1, "map")]),
    )?;
    db.set_saved_at(10)?;
    let inventory = Reader::open(&lab.path)?;
    assert_eq!(inventory.searchable_chat_id(&provider)?, None);

    let thread = SourceId::new(App::T3, "thread");
    db.save(&Save {
        chat: Some(chat),
        details: &Details {
            app: App::T3,
            ..details()
        },
        originals: &[original(&thread, "position")],
        text: Text::Append(&[entry(&thread, 2, "new T3 message")]),
        active: Default::default(),
    })?;
    let worker = Reader::open(&lab.path)?;
    assert_eq!(worker.saved_at()?, inventory.saved_at()?);
    assert_eq!(worker.searchable_chat_id(&provider)?, None);
    assert_eq!(worker.searchable_chat_id(&thread)?, None);
    assert_eq!(inventory.searchable_chat_id(&provider)?, None);
    db.mark_gone(&thread, 20)?;
    let after = Reader::open(&lab.path)?;
    assert_eq!(after.searchable_chat_id(&provider)?, None);
    assert_eq!(after.searchable_chat_id(&thread)?, Some(chat));
    assert!(after.has_searchable()?);
    assert!(!worker.has_searchable()?);
    assert!(!inventory.has_searchable()?);
    assert_eq!(worker.searchable_chat_id(&provider)?, None);
    Ok(())
}

fn all(db: &Reader, chat: i64, filter: &Filter) -> Result<Vec<Entry>> {
    let mut found = vec![];
    db.scan(chat, filter, |e| {
        found.push(e);
        Ok(true)
    })?;
    Ok(found)
}
fn blocks(path: &Path, chat: i64) -> i64 {
    Connection::open(path)
        .unwrap()
        .query_row("SELECT count(*) FROM blocks WHERE chat_id=?", [chat], |r| {
            r.get(0)
        })
        .unwrap()
}

#[test]
fn a_cleanup_check_only_covers_the_original_at_its_checked_position() -> Result<()> {
    let lab = lab();
    let a = log("a");
    let mut db = Writer::open(&lab.path)?;
    let id = db.save(&Save {
        chat: None,
        details: &details(),
        originals: &[original(&a, "one")],
        text: Text::Append(&[entry(&a, 1, "blue")]),
        active: Default::default(),
    })?;
    db.mark_checked(&a, 9500)?;
    for (position, expected) in [("one", Some(9500)), ("two", None)] {
        db.save(&Save {
            chat: Some(id),
            details: &details(),
            originals: &[original(&a, position)],
            text: Text::Append(&[]),
            active: Default::default(),
        })?;
        assert_eq!(db.source(&a)?.unwrap().checked_at, expected);
    }
    Ok(())
}

#[test]
fn what_is_written_is_read_back_and_found() -> Result<()> {
    let lab = lab();
    let a = log("aaaa");
    let mut entries = vec![
        entry(&a, 1, "Where is the Map?"),
        entry(&a, 2, "Üeber there\0with a NUL and a\nline"),
        entry(&a, 3, ""),
        entry(&a, 4, "Read map.rs"),
    ];
    entries[1].to = Some("codex:bbbb".into());
    entries[3].kind = EntryKind::Shown;
    entries[3].same_as = vec!["t3:cccc.7".into(), "t3:cccc.8".into()];
    let mut about = details();
    about.finished = Some(Finished {
        at: 9000,
        how: FinishedHow::Archived,
    });
    about.tokens = Tokens {
        cached_in: 5,
        uncached_in: 6,
        output: 7,
    };
    about.model = Some("opus".into());
    let mut db = Writer::open(&lab.path)?;
    let id = db.save(&Save {
        chat: None,
        details: &about,
        originals: &[
            original(&a, "byte 90"),
            original(&SourceId::new(App::T3, "cccc"), "0"),
        ],
        text: Text::Append(&entries),
        active: Default::default(),
    })?;
    db.mark_checked(&a, 9500)?;
    db.set_saved_at(9900)?;
    drop(db);

    let db = Reader::open(&lab.path)?;
    assert_eq!(all(&db, id, &Filter::default())?, entries);
    let chats = db.chats()?;
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].details, about);
    assert_eq!(
        (chats[0].started_at, chats[0].last_at, chats[0].deleted_at),
        (Some(1000), Some(4000), None)
    );
    assert_eq!(db.saved_at()?, Some(9900));

    let hits = all(
        &db,
        id,
        &Filter {
            pattern: Some(Pattern::literal(&["MAP"], true)?),
            ..Filter::default()
        },
    )?;
    assert_eq!(hits, [entries[0].clone(), entries[3].clone()]);
    let source = db
        .source(&SourceId::of_reference(&hits[1].reference)?)?
        .unwrap();
    assert_eq!((source.chat, source.read_up_to.as_str()), (id, "byte 90"));
    assert_eq!((source.checked_at, source.gone_at), (Some(9500), None));
    assert_eq!(db.sources()?.len(), 2);
    assert_eq!(db.sources()?[0], source);

    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&lab.path), 0o600);
    assert_eq!(mode(lab.path.parent().unwrap()), 0o700);
    Ok(())
}

#[test]
fn a_replacement_updates_the_native_id_position_and_text() -> Result<()> {
    let lab = lab();
    let mut db = Writer::open(&lab.path)?;
    let a = log("aaaa");
    let mut message = entry(&a, 1, "same reply");
    let mut chat = None;
    for (line, key, body) in [
        (1, None, "same reply"),
        (1, Some("x"), "same reply"),
        (5, Some("x"), "same reply"),
        (5, Some("x"), "edited"),
        (5, Some("y"), "edited"),
    ] {
        message.reference = format!("{a}.L{line}");
        message.native_id = key.map(str::to_owned);
        message.text = body.into();
        let id = save(
            &mut db,
            chat,
            &a,
            Text::Replace(std::slice::from_ref(&message)),
        )?;
        chat = Some(id);
        assert_eq!(all(&db, id, &Filter::default())?, [message.clone()]);
    }
    Ok(())
}

#[test]
fn a_live_chat_grows_without_piling_up_blocks() -> Result<()> {
    let lab = lab();
    let a = log("aaaa");
    let mut db = Writer::open(&lab.path)?;
    let id = save(&mut db, None, &a, Text::Append(&[]))?;
    assert_eq!(db.chat(id)?.unwrap().started_at, None);
    let mut expected = vec![];
    for night in 0..40 {
        let new: Vec<_> = (0..3)
            .map(|i| entry(&a, night * 3 + i, format!("night {night} line {i}")))
            .collect();
        save(&mut db, Some(id), &a, Text::Append(&new))?;
        expected.extend(new);
    }
    assert_eq!(all(&db, id, &Filter::default())?, expected);
    assert_eq!(blocks(&lab.path, id), 1);

    let big: Vec<_> = [300 << 10, 300 << 10, 3 << 20, 10]
        .iter()
        .enumerate()
        .map(|(i, len)| entry(&a, 1000 + i, "x".repeat(*len)))
        .collect();
    save(&mut db, Some(id), &a, Text::Append(&big))?;
    expected.extend(big);
    assert_eq!(all(&db, id, &Filter::default())?, expected);
    assert_eq!(blocks(&lab.path, id), 4);
    assert_eq!(db.chat(id)?.unwrap().last_at, Some(1_003_000));
    Ok(())
}

#[test]
fn what_is_not_saved_still_dates_the_chat() -> Result<()> {
    let lab = lab();
    let a = log("aaaa");
    let mut db = Writer::open(&lab.path)?;
    let mut save = |chat, text, active: &[i64]| -> Result<_> {
        let id = db.save(&Save {
            chat,
            details: &details(),
            originals: &[original(&a, "here")],
            text,
            active: active.iter().copied().collect(),
        })?;
        let chat = db.chat(id)?.unwrap();
        Ok((id, chat.started_at, chat.last_at))
    };
    let (id, ..) = save(None, Text::Append(&[]), &[5_000])?;
    let two = [entry(&a, 3, "one"), entry(&a, 4, "two")];
    assert_eq!(
        save(Some(id), Text::Append(&two[..1]), &[])?,
        (id, Some(3_000), Some(5_000))
    );
    assert_eq!(
        save(Some(id), Text::Append(&[]), &[9_000, 1_000])?,
        (id, Some(1_000), Some(9_000))
    );
    assert_eq!(
        save(Some(id), Text::Append(&[]), &[])?,
        (id, Some(1_000), Some(9_000))
    );
    assert_eq!(
        save(Some(id), Text::Replace(&two), &[7_000])?,
        (id, Some(3_000), Some(7_000))
    );
    Ok(())
}

#[test]
fn a_save_without_news_writes_nothing() -> Result<()> {
    let lab = lab();
    let a = log("aaaa");
    let mut db = Writer::open(&lab.path)?;
    let id = save(&mut db, None, &a, Text::Append(&[entry(&a, 1, "one")]))?;
    let wal = PathBuf::from(format!("{}-wal", lab.path.display()));
    let before = fs::metadata(&wal)?.len();
    save(&mut db, Some(id), &a, Text::Append(&[]))?;
    assert_eq!(fs::metadata(&wal)?.len(), before);
    save(&mut db, Some(id), &a, Text::Append(&[entry(&a, 2, "two")]))?;
    assert!(fs::metadata(&wal)?.len() > before);
    Ok(())
}

#[test]
fn a_failed_save_leaves_everything_as_it_was() -> Result<()> {
    let lab = lab();
    let (a, b) = (log("aaaa"), log("bbbb"));
    let mut db = Writer::open(&lab.path)?;
    let first = [entry(&a, 1, "one")];
    let id = save(&mut db, None, &a, Text::Append(&first))?;
    let before = (db.chats()?, db.sources()?);
    let stray = [entry(&a, 2, "two"), entry(&b, 1, "from elsewhere")];
    assert!(save(&mut db, Some(id), &a, Text::Append(&stray)).is_err());
    assert!(save(&mut db, None, &b, Text::Append(&stray)).is_err());
    let twice = [entry(&a, 2, "two"), entry(&a, 2, "also two")];
    assert!(save(&mut db, Some(id), &a, Text::Append(&twice)).is_err());
    let mut orphan = details();
    orphan.started_by = Some(999);
    assert!(db
        .save(&Save {
            chat: Some(id),
            details: &orphan,
            originals: &[original(&a, "further")],
            text: Text::Append(&[entry(&a, 2, "two")]),
            active: Default::default(),
        })
        .is_err());
    assert_eq!((db.chats()?, db.sources()?), before);
    assert_eq!(all(&db, id, &Filter::default())?, first);
    Ok(())
}

#[test]
fn replacing_text_keeps_what_other_originals_said() -> Result<()> {
    let lab = lab();
    let (a, b) = (log("aaaa"), log("bbbb"));
    let mut db = Writer::open(&lab.path)?;
    let old = [entry(&a, 1, "old a"), entry(&b, 1, "old b")];
    let both = [original(&a, "1"), original(&b, "1")];
    let about = details();
    let whole = |chat, text| Save {
        chat,
        details: &about,
        originals: &both,
        text,
        active: Default::default(),
    };
    let id = db.save(&whole(None, Text::Append(&old)))?;
    let new = [entry(&a, 1, "new a")];
    assert!(save(&mut db, Some(id), &a, Text::Replace(&new)).is_err());
    assert_eq!(all(&db, id, &Filter::default())?, old);

    assert!(!db.mark_gone(&b, 5000)?);
    assert!(save(&mut db, Some(id), &a, Text::Replace(&new)).is_err());
    save(&mut db, Some(id), &a, Text::Append(&[entry(&a, 2, "more")]))?;
    assert_eq!(all(&db, id, &Filter::default())?.len(), 3);
    let altered = [new[0].clone(), entry(&b, 1, "altered b")];
    assert!(save(&mut db, Some(id), &a, Text::Replace(&altered)).is_err());
    let carried = [new[0].clone(), old[1].clone()];
    save(&mut db, Some(id), &a, Text::Replace(&carried))?;
    assert_eq!(all(&db, id, &Filter::default())?, carried);
    assert_eq!(db.source(&b)?.unwrap().gone_at, Some(5000));

    db.save(&whole(Some(id), Text::Replace(&new)))?;
    assert_eq!(all(&db, id, &Filter::default())?, new);
    assert!(db.sources()?.iter().all(|s| s.gone_at.is_none()));
    Ok(())
}

#[test]
fn two_chats_that_turn_out_to_be_one_are_joined() -> Result<()> {
    let lab = lab();
    let (a, b) = (log("aaaa"), log("bbbb"));
    let thread = SourceId::new(App::T3, "cccc");
    let mut db = Writer::open(&lab.path)?;
    let alone = save(&mut db, None, &a, Text::Append(&[entry(&a, 1, "words")]))?;
    let raw = Connection::open(&lab.path)?;
    let mut child = details();
    child.kind = ChatKind::Subagent;
    child.started_by = Some(alone);
    let child = db.save(&Save {
        chat: None,
        details: &child,
        originals: &[original(&b, "1")],
        text: Text::Append(&[]),
        active: Default::default(),
    })?;
    let text = [entry(&thread, 1, "words"), entry(&a, 2, "Read map.rs")];
    let about = details();
    let originals = [original(&thread, "1"), original(&a, "1")];
    let mut join = Save {
        chat: None,
        details: &about,
        originals: &originals,
        text: Text::Append(&text),
        active: Default::default(),
    };
    assert!(db.save(&join).is_err());
    join.text = Text::Replace(&text);
    let joined = db.save(&join)?;
    assert_eq!(db.chat(alone)?, None);
    assert_eq!(db.chat(child)?.unwrap().details.started_by, Some(joined));
    assert_eq!(db.source(&a)?.unwrap().chat, joined);
    assert_eq!(all(&db, joined, &Filter::default())?, text);
    assert_eq!(
        raw.query_row("SELECT count(*) FROM entries", [], |r| r.get::<_, usize>(0))?,
        text.len()
    );
    for change in [
        "DELETE FROM sources WHERE id='cccc'".to_owned(),
        "UPDATE sources SET source_key=999 WHERE id='cccc'".to_owned(),
        "UPDATE sources SET id='renamed' WHERE id='cccc'".to_owned(),
        format!("UPDATE sources SET chat_id={child} WHERE id='cccc'"),
        format!("INSERT OR REPLACE INTO sources(chat_id,store,id,ref,present,read_up_to,cached_in,uncached_in,output)
                VALUES({joined},'t3','cccc','x',1,x'',0,0,0)"),
    ] {
        assert!(raw.execute(&change, []).is_err(),"{change}");
    }
    assert_eq!(all(&db, joined, &Filter::default())?, text);
    Ok(())
}

#[test]
fn joining_takes_along_what_is_gone() -> Result<()> {
    let lab = lab();
    let (a, b, c, d) = (log("aaaa"), log("bbbb"), log("cccc"), log("dddd"));
    let mut db = Writer::open(&lab.path)?;
    let about = details();
    let mut chat = |x: &SourceId, y: &SourceId| {
        db.save(&Save {
            chat: None,
            details: &about,
            originals: &[original(x, "1"), original(y, "1")],
            text: Text::Append(&[entry(x, 1, "one"), entry(y, 1, "two")]),
            active: Default::default(),
        })
    };
    let (first, second) = (chat(&a, &b)?, chat(&c, &d)?);
    db.mark_gone(&b, 5000)?;
    db.mark_gone(&d, 6000)?;
    let join = |db: &mut Writer, text: &[Entry]| {
        db.save(&Save {
            chat: Some(first),
            details: &about,
            originals: &[original(&a, "2"), original(&c, "2")],
            text: Text::Replace(text),
            active: Default::default(),
        })
    };
    let mut text = vec![
        entry(&a, 1, "one"),
        entry(&b, 1, "two"),
        entry(&c, 1, "one"),
    ];
    let lost = join(&mut db, &text).unwrap_err().to_string();
    assert!(lost.contains("would lose claude:dddd.L1"), "{lost}");
    assert_eq!(db.chats()?.len(), 2);
    text.push(entry(&d, 1, "two"));
    join(&mut db, &text)?;
    assert_eq!(db.chat(second)?, None);
    assert_eq!(all(&db, first, &Filter::default())?, text);
    assert_eq!(db.sources_of(first)?.len(), 4);
    assert_eq!(db.source(&d)?.unwrap().gone_at, Some(6000));
    assert!(!db.mark_gone(&a, 7000)?);
    assert!(db.mark_gone(&c, 7000)?);
    Ok(())
}

#[test]
fn a_deleted_chat_can_never_change() -> Result<()> {
    let lab = lab();
    let (a, b, c) = (log("aaaa"), log("bbbb"), log("cccc"));
    let mut db = Writer::open(&lab.path)?;
    let live = save(&mut db, None, &c, Text::Append(&[entry(&c, 1, "live")]))?;
    let mut about = details();
    about.started_by = Some(live);
    let text = [entry(&a, 1, "kept"), entry(&b, 2, "for good")];
    let dead = db.save(&Save {
        chat: None,
        details: &about,
        originals: &[original(&a, "1"), original(&b, "1")],
        text: Text::Append(&text),
        active: Default::default(),
    })?;
    assert!(!db.mark_gone(&a, 7000)?);
    assert_eq!(db.chat(dead)?.unwrap().deleted_at, None);
    assert!(db.mark_gone(&b, 8000)?);
    assert_eq!(db.chat(dead)?.unwrap().deleted_at, Some(8000));

    let more = [entry(&a, 3, "more")];
    assert!(save(&mut db, Some(dead), &a, Text::Append(&more)).is_err());
    assert!(save(&mut db, Some(dead), &a, Text::Append(&[])).is_err());
    assert!(save(&mut db, Some(dead), &a, Text::Replace(&more)).is_err());
    assert!(save(&mut db, Some(live), &a, Text::Replace(&more)).is_err());
    assert!(save(&mut db, None, &a, Text::Replace(&more)).is_err());
    assert!(db.mark_gone(&a, 9000).is_err());
    assert!(db.mark_checked(&a, 9000).is_err());
    let before = (db.chats()?, db.sources()?);
    drop(db);

    let raw = Connection::open(&lab.path)?;
    let dead_row = format!("SELECT {dead},store,id||'x',ref FROM sources WHERE chat_id={live}");
    for change in [
        format!("UPDATE chats SET title='x' WHERE id={dead}"),
        format!("UPDATE chats SET state='live',deleted_at=NULL WHERE id={dead}"),
        format!("UPDATE chats SET title=title WHERE id={dead}"),
        format!("UPDATE chats SET id=999 WHERE id={dead}"),
        format!("UPDATE OR REPLACE chats SET id={dead} WHERE id={live}"),
        format!("DELETE FROM chats WHERE id={dead}"),
        format!("DELETE FROM chats WHERE id={live}"),
        "DELETE FROM chats".into(),
        format!(
            "INSERT OR REPLACE INTO chats(id,app,kind,state,cached_in,uncached_in,output)
             VALUES({dead},'t3','main','live',0,0,0)"
        ),
        format!(
            "INSERT INTO chats(id,app,kind,state,cached_in,uncached_in,output)
             VALUES({dead},'t3','main','live',0,0,0) ON CONFLICT DO UPDATE SET title='x'"
        ),
        format!("UPDATE sources SET ref='x' WHERE chat_id={dead}"),
        format!("UPDATE sources SET chat_id={dead} WHERE chat_id={live}"),
        format!("UPDATE sources SET chat_id={live} WHERE chat_id={dead}"),
        format!("UPDATE OR REPLACE sources SET id='aaaa' WHERE chat_id={live}"),
        format!("DELETE FROM sources WHERE chat_id={dead}"),
        format!(
            "INSERT INTO sources(chat_id,store,id,ref,present,read_up_to)
             SELECT *,1,x'' FROM ({dead_row})"
        ),
        format!(
            "INSERT OR REPLACE INTO sources(chat_id,store,id,ref,present,read_up_to)
             VALUES({live},'claude','aaaa','x',1,x'')"
        ),
        format!("UPDATE blocks SET body=x'00' WHERE chat_id={dead}"),
        format!("UPDATE OR REPLACE blocks SET chat_id={dead} WHERE chat_id={live}"),
        format!("UPDATE blocks SET chat_id={live},seq=9 WHERE chat_id={dead}"),
        format!("DELETE FROM blocks WHERE chat_id={dead}"),
        format!("INSERT INTO blocks(chat_id,seq,first_at,last_at,body) VALUES({dead},9,0,0,x'00')"),
        format!("INSERT OR REPLACE INTO blocks(chat_id,seq,first_at,last_at,body) VALUES({dead},0,0,0,x'00')"),
    ] {
        let refused = raw.execute_batch(&change).unwrap_err().to_string();
        assert!(
            refused.contains("a deleted chat can never change")
                || refused.contains("a chat keeps its number")
                || refused.contains("cannot change source identity")
                || refused.contains("cannot replace a captured source")
                || refused.contains("cannot discard a captured source"),
            "{change}: {refused}"
        );
    }
    raw.execute_batch("ALTER TABLE chats ADD COLUMN extra INTEGER NOT NULL DEFAULT 0")?;
    drop(raw);
    let db = Reader::open(&lab.path)?;
    assert_eq!((db.chats()?, db.sources()?), before);
    assert_eq!(all(&db, dead, &Filter::default())?, text);
    Ok(())
}

#[test]
fn a_second_writer_is_refused() -> Result<()> {
    let lab = lab();
    let first = Writer::open(&lab.path)?;
    let refused = Writer::open(&lab.path).err().unwrap().to_string();
    assert!(refused.contains("already writing"), "{refused}");
    let link = lab.path.with_file_name("link.db");
    std::os::unix::fs::symlink(&lab.path, &link)?;
    assert!(Writer::open(&link).is_err());
    Reader::open(&lab.path)?;
    drop(first);
    Writer::open(&link)?;
    Ok(())
}

#[test]
fn unknown_versions_and_files_are_clear_errors() -> Result<()> {
    let lab = lab();
    let a = log("aaaa");
    let missing = Reader::open(&lab.path).err().unwrap().to_string();
    assert!(missing.contains("no saved chats at"), "{missing}");
    assert!(!lab.path.exists());
    let mut db = Writer::open(&lab.path)?;
    let id = save(&mut db, None, &a, Text::Append(&[entry(&a, 1, "one")]))?;
    drop(db);

    let raw = Connection::open(&lab.path)?;
    let body: Vec<u8> = raw.query_row("SELECT body FROM blocks", [], |r| r.get(0))?;
    for at in 0..body.len() {
        let mut bad = body.clone();
        bad[at] ^= 1;
        raw.execute("UPDATE blocks SET body=?", [&bad])?;
        let read = all(&Reader::open(&lab.path)?, id, &Filter::default());
        if let Ok(read) = read {
            assert_eq!(read, [entry(&a, 1, "one")], "byte {at}");
        }
    }

    raw.execute("UPDATE blocks SET body=?", [&body])?;
    for (layout, says) in [
        (8, "newer version (layout 8"),
        (6, "older version (layout 6"),
        (5, "older version (layout 5"),
        (4, "older version (layout 4"),
    ] {
        raw.execute("UPDATE info SET schema=?", [layout])?;
        raw.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        let before = fs::read(&lab.path)?;
        for error in [
            Reader::open(&lab.path).err().unwrap(),
            Writer::open(&lab.path).err().unwrap(),
        ] {
            let error = format!("{error:#}");
            assert!(error.contains(says), "{error}");
        }
        assert_eq!(fs::read(&lab.path)?, before, "layout {layout} was changed");
    }

    let other = lab.path.with_file_name("other.db");
    Connection::open(&other)?.execute_batch("CREATE TABLE t(x)")?;
    let before = fs::read(&other)?;
    assert!(Reader::open(&other).is_err() && Writer::open(&other).is_err());
    assert_eq!(fs::read(&other)?, before);
    Ok(())
}

#[test]
fn a_reader_sees_one_moment() -> Result<()> {
    let lab = lab();
    let a = log("aaaa");
    let mut db = Writer::open(&lab.path)?;
    let id = save(&mut db, None, &a, Text::Append(&[entry(&a, 1, "one")]))?;
    let before = Reader::open(&lab.path)?;
    save(&mut db, Some(id), &a, Text::Append(&[entry(&a, 2, "two")]))?;
    assert_eq!(all(&before, id, &Filter::default())?.len(), 1);
    assert_eq!(
        all(&Reader::open(&lab.path)?, id, &Filter::default())?.len(),
        2
    );
    Ok(())
}

#[test]
fn a_read_only_folder_can_still_be_searched() -> Result<()> {
    let lab = lab();
    let a = log("aaaa");
    let mut db = Writer::open(&lab.path)?;
    let id = save(&mut db, None, &a, Text::Append(&[entry(&a, 1, "one")]))?;
    drop(db);
    let dir = lab.path.parent().unwrap();
    let allow = |mode| fs::set_permissions(dir, fs::Permissions::from_mode(mode));
    allow(0o500)?;
    let read = Reader::open(&lab.path).and_then(|r| Ok((all(&r, id, &Filter::default())?, r)));
    allow(0o700)?;
    let (found, reader) = read?;
    assert_eq!(found.len(), 1);

    let mut db = Writer::open(&lab.path)?;
    save(&mut db, Some(id), &a, Text::Append(&[entry(&a, 2, "two")]))?;
    let killed = dir.with_file_name("killed");
    fs::create_dir(&killed)?;
    for name in ["chats.db", "chats.db-wal", "chats.db-shm"] {
        fs::copy(dir.join(name), killed.join(name))?;
    }
    drop(db);
    fs::set_permissions(&killed, fs::Permissions::from_mode(0o500))?;
    let read = Reader::open(&killed.join("chats.db")).and_then(|r| all(&r, id, &Filter::default()));
    fs::set_permissions(&killed, fs::Permissions::from_mode(0o700))?;
    assert_eq!(read?.len(), 2);

    assert!(all(&reader, id, &Filter::default()).is_err());
    Ok(())
}

#[test]
#[ignore = "only a helper for a_killed_save_is_all_or_nothing"]
fn save_until_killed() {
    priority::background();
    let path = PathBuf::from(std::env::var_os("STORE_TO_FILL").unwrap());
    let a = log("aaaa");
    let mut db = Writer::open(&path).unwrap();
    loop {
        let (chat, done) = match db.source(&a).unwrap() {
            Some(s) => (Some(s.chat), s.read_up_to.parse::<usize>().unwrap()),
            None => (None, 0),
        };
        let new: Vec<_> = (done..done + 20)
            .map(|n| entry(&a, n, format!("{n} ").repeat(500)))
            .collect();
        db.save(&Save {
            chat,
            details: &details(),
            originals: &[original(&a, &(done + 20).to_string())],
            text: Text::Append(&new),
            active: Default::default(),
        })
        .unwrap();
    }
}

#[test]
fn a_killed_save_is_all_or_nothing() -> Result<()> {
    priority::background();
    let lab = lab();
    let a = log("aaaa");
    let mut last = 0;
    for round in 0..12 {
        let mut child = Command::new(std::env::current_exe()?)
            .args(["--exact", "--ignored", "save_until_killed"])
            .env("STORE_TO_FILL", &lab.path)
            .stdout(std::process::Stdio::null())
            .spawn()?;
        let start = Instant::now();
        let committed = loop {
            if let Ok(Some(source)) = Reader::open(&lab.path).and_then(|db| db.source(&a)) {
                if let Ok(count) = source.read_up_to.parse::<usize>() {
                    if count > last {
                        break count;
                    }
                }
            }
            if let Some(status) = child.try_wait()? {
                anyhow::bail!("writer exited before saving: {status}");
            }
            if start.elapsed() > Duration::from_secs(30) {
                child.kill()?;
                child.wait()?;
                anyhow::bail!("writer did not commit a save within 30 seconds");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        std::thread::sleep(Duration::from_millis(150 + round * 13));
        child.kill()?;
        child.wait()?;
        let db = Reader::open(&lab.path)?;
        let source = db.source(&a)?.expect("a committed source was lost");
        let saved: usize = source.read_up_to.parse()?;
        assert!(saved >= committed, "a finished save was lost");
        last = saved;
        let text = all(&db, source.chat, &Filter::default())?;
        assert_eq!(text.len(), saved);
        assert!(text
            .iter()
            .enumerate()
            .all(|(n, e)| *e == entry(&a, n, format!("{n} ").repeat(500))));
        let whole: String =
            Connection::open(&lab.path)?.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        assert_eq!(whole, "ok");
    }
    Ok(())
}

#[test]
fn a_scan_finds_exactly_the_entries_that_match() -> Result<()> {
    priority::background();
    let lab = lab();
    let a = log("aaaa");
    let words = [
        "map", "Map", "MAPS", "lamp", "build", "Straße", "ſap", "lock", "screen", "\n", "\0", "İ",
    ];
    let whos = [Who::Human, Who::Agent, Who::AgentBrief, Who::Injected];
    let kinds = [EntryKind::Message, EntryKind::Shown, EntryKind::Plan];
    let mut state = 7u64;
    let mut pick = |n: usize| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize % n
    };
    let entries: Vec<_> = (0..3000)
        .map(|n| {
            let len = pick(6) * pick(60);
            let text: Vec<_> = (0..len).map(|_| words[pick(words.len())]).collect();
            Entry {
                time: 1000 * n as i64 - 500 * pick(5) as i64,
                who: whos[pick(4)],
                kind: kinds[pick(3)],
                queued: pick(9) == 0,
                copied_from: (n < 700).then(|| log("parent")),
                ..entry(&a, n, text.join(" "))
            }
        })
        .collect();
    let mut db = Writer::open(&lab.path)?;
    let id = save(&mut db, None, &a, Text::Append(&entries))?;
    assert!(blocks(&lab.path, id) > 1);

    let contains = |e: &Entry, t: &str| e.text.to_lowercase().contains(&t.to_lowercase());
    let mut filters = vec![Filter::default()];
    for all_terms in [true, false] {
        for terms in [
            vec!["map"],
            vec!["lock screen"],
            vec!["maps", "lock"],
            vec!["a\0b"],
        ] {
            let pattern = Pattern::literal(&terms, all_terms)?;
            for e in &entries {
                let found = terms.iter().filter(|t| contains(e, t)).count();
                let expected = found > 0 && (!all_terms || found == terms.len());
                assert_eq!(pattern.hits(&e.text).is_some(), expected);
            }
            filters.push(Filter {
                pattern: Some(pattern),
                ..Filter::default()
            });
        }
        for terms in [
            vec!["^map"],
            vec!["screen$", r"\bmap\b"],
            vec!["lamp[^x]*lock"],
        ] {
            filters.push(Filter {
                pattern: Some(Pattern::regex(&terms, all_terms)?),
                ..Filter::default()
            });
        }
    }
    let narrowed: Vec<_> = filters
        .iter()
        .flat_map(|f| {
            [
                Filter {
                    who: vec![Who::Human],
                    ..f.clone()
                },
                Filter {
                    kinds: vec![EntryKind::Message, EntryKind::Plan],
                    since: Some(700_500),
                    until: Some(2_100_000),
                    ..f.clone()
                },
            ]
        })
        .collect();
    filters.extend(narrowed);
    for f in &filters {
        let expected: Vec<_> = entries.iter().filter(|e| f.accepts(e)).cloned().collect();
        assert_eq!(all(&db, id, f)?, expected);
    }
    assert!(Pattern::literal::<&str>(&[], true).is_err());
    assert!(Pattern::literal(&[""], false).is_err());

    let mut seen = 0;
    db.scan(id, &Filter::default(), |_| {
        seen += 1;
        Ok(seen < 5)
    })?;
    assert_eq!(seen, 5);
    assert!(db
        .scan(id, &Filter::default(), |_| anyhow::bail!("stop"))
        .is_err());
    Ok(())
}

#[test]
fn scans_skip_excluded_blocks_but_validate_the_whole_selected_block() -> Result<()> {
    let lab = lab();
    let a = log("aaaa");
    let mut db = Writer::open(&lab.path)?;
    let text = [
        entry(&a, 1, "human words"),
        entry(&a, 2, "agent words"),
        entry(&a, 3, "y".repeat(600 << 10)),
    ];
    let id = save(&mut db, None, &a, Text::Append(&text))?;
    drop(db);
    let raw = Connection::open(&lab.path)?;
    let mut body: Vec<u8> =
        raw.query_row("SELECT body FROM blocks WHERE seq=0", [], |r| r.get(0))?;

    raw.execute("UPDATE blocks SET body=x'ff' WHERE seq=1", [])?;
    let db = Reader::open(&lab.path)?;
    let early = Filter {
        until: Some(2000),
        ..Filter::default()
    };
    assert!(all(&db, id, &Filter::default()).is_err());
    assert_eq!(all(&db, id, &early)?, text[..2]);
    let human = Filter {
        who: vec![Who::Human],
        ..early
    };
    assert_eq!(all(&db, id, &human)?, text[..1]);
    drop(db);
    *body.last_mut().unwrap() ^= 1;
    raw.execute("UPDATE blocks SET body=? WHERE seq=0", [body])?;
    assert!(all(&Reader::open(&lab.path)?, id, &human).is_err());
    Ok(())
}

#[test]
fn rewind_edit_and_restart_keep_only_the_current_text() -> Result<()> {
    let lab = lab();
    let a = log("aaaa");
    let mut db = Writer::open(&lab.path)?;
    let old = [entry(&a, 1, "continue"), entry(&a, 2, "blue")];
    let new = [entry(&a, 1, "continue"), entry(&a, 2, "green")];
    let chat = save(&mut db, None, &a, Text::Replace(&old))?;
    let raw = Connection::open(&lab.path)?;
    let count = || raw.query_row("SELECT count(*) FROM entries", [], |r| r.get::<_, i64>(0));
    save(&mut db, Some(chat), &a, Text::Replace(&old[..1]))?;
    assert_eq!(all(&db, chat, &Filter::default())?, old[..1]);
    assert_eq!(count()?, 1);
    save(&mut db, Some(chat), &a, Text::Replace(&old))?;
    assert_eq!(count()?, 2);
    assert_eq!(all(&db, chat, &Filter::default())?, old);
    save(&mut db, Some(chat), &a, Text::Replace(&new))?;
    save(&mut db, Some(chat), &a, Text::Replace(&new))?;
    drop(db);
    assert_eq!(count()?, 2);
    let db = Reader::open(&lab.path)?;
    assert_eq!(all(&db, chat, &Filter::default())?, new);
    assert!(all(
        &db,
        chat,
        &Filter {
            pattern: Some(Pattern::literal(&["blue"], true)?),
            ..Filter::default()
        }
    )?
    .is_empty());
    Ok(())
}

#[test]
fn shared_messages_preserve_identity_across_nights_and_fail_closed() -> Result<()> {
    let lab = lab();
    let text = "é".repeat(128);
    let mut db = Writer::open(&lab.path)?;
    let mut chats = vec![];
    for name in ["a", "b", "c"] {
        let source = log(name);
        let mut entries = vec![
            entry(&source, 1, &text),
            entry(&source, 2, "2"),
            entry(&source, 3, "x".repeat(255)),
            entry(&source, 4, format!("{text}{name}")),
        ];
        entries[0].who = if name == "a" {
            Who::Human
        } else {
            Who::Injected
        };
        entries[0].native_id = Some(name.into());
        let id = save(&mut db, None, &source, Text::Append(&entries))?;
        assert_eq!(all(&db, id, &Filter::default())?, entries);
        chats.push((id, entries));
        if name == "b" {
            drop(db);
            db = Writer::open(&lab.path)?;
        }
    }
    drop(db);
    let raw = Connection::open(&lab.path)?;
    assert_eq!(
        raw.query_row("SELECT count(*) FROM texts", [], |r| r.get::<_, usize>(0))?,
        1
    );
    for sql in [
        "DELETE FROM texts",
        "UPDATE texts SET body=x'00'",
        "INSERT OR REPLACE INTO texts SELECT * FROM texts",
    ] {
        assert!(raw.execute(sql, []).is_err());
    }
    for (id, entries) in &chats {
        assert_eq!(
            all(&Reader::open(&lab.path)?, *id, &Filter::default())?,
            *entries
        );
    }
    raw.execute_batch("PRAGMA foreign_keys=OFF; DROP TRIGGER texts_delete; DELETE FROM texts;")?;
    for (id, _) in &chats[1..] {
        assert!(all(&Reader::open(&lab.path)?, *id, &Filter::default()).is_err());
    }
    Ok(())
}

#[test]
fn rewinds_keep_current_alternate_links_and_detect_missing_slots() -> Result<()> {
    let lab = lab();
    let mut db = Writer::open(&lab.path)?;
    let a = log("a");
    let b = log("b");
    let originals = [original(&a, "1"), original(&b, "2")];
    let details = details();
    let entries: Vec<_> = (0..1025)
        .map(|i| {
            let mut e = entry(&a, i, format!("line {i}"));
            e.same_as.push(format!("{b}.L{i}"));
            e.native_id = Some(format!("id {i}"));
            e
        })
        .collect();
    let mut request = Save {
        chat: None,
        details: &details,
        originals: &originals,
        text: Text::Replace(&entries),
        active: Default::default(),
    };
    let chat = db.save(&request)?;
    request.chat = Some(chat);
    let raw = Connection::open(&lab.path)?;
    for length in [511, 512, 513, 1025, 511] {
        request.text = Text::Replace(&entries[..length]);
        db.save(&request)?;
        assert_eq!(all(&db, chat, &Filter::default())?, entries[..length]);
    }
    let mut edited = entries.clone();
    edited[511].text = "changed".into();
    request.text = Text::Replace(&edited);
    db.save(&request)?;
    assert!(!db.save_changes(&request)?.1);
    assert_eq!(all(&db, chat, &Filter::default())?, edited);
    assert!(raw.execute("DELETE FROM entries WHERE slot=5", []).is_err());
    raw.execute_batch("DROP TRIGGER entries_delete; DELETE FROM entries WHERE slot=5")?;
    assert!(db.save(&request).is_err());
    assert!(all(&db, chat, &Filter::default()).is_err());
    Ok(())
}
#[test]
fn nightly_saves_reuse_promoted_text_without_rewriting_other_chats() -> Result<()> {
    let lab = lab();
    let a = log("a");
    let b = log("b");
    let mut writer = Writer::open(&lab.path)?;
    let shared = "shared across the archive".repeat(20);
    let first = save(
        &mut writer,
        None,
        &a,
        Text::Append(&[entry(&a, 1, &shared)]),
    )?;
    let mut messages = vec![entry(&b, 1, &shared)];
    let second = save(&mut writer, None, &b, Text::Append(&messages))?;
    drop(writer);
    let inspect = Connection::open(&lab.path)?;
    inspect.execute_batch(&format!(
        "CREATE TRIGGER freeze_first BEFORE UPDATE ON blocks
        WHEN OLD.chat_id={first} BEGIN SELECT RAISE(ABORT,'unrelated block rewritten'); END;"
    ))?;
    let start = Reader::open(&lab.path)?;
    for day in [2, 3, 5, 15, 16] {
        let mut writer = Writer::open(&lab.path)?;
        messages.push(entry(&b, day, &shared));
        let about = details();
        let sources = [original(&b, &day.to_string())];
        let update = Save {
            chat: Some(second),
            details: &about,
            originals: &sources,
            text: Text::Replace(&messages),
            active: Default::default(),
        };
        assert!(writer.save_changes(&update)?.1);
        assert!(!writer.save_changes(&update)?.1);
        assert_eq!(all(&writer, second, &Filter::default())?, messages);
        assert_eq!(all(&start, second, &Filter::default())?, messages[..1]);
    }
    assert_eq!(
        inspect.query_row("SELECT count(*) FROM texts", [], |r| r.get::<_, i64>(0))?,
        1
    );
    inspect
        .execute_batch("PRAGMA foreign_keys=OFF; DROP TRIGGER texts_delete; DELETE FROM texts")?;
    let reader = Reader::open(&lab.path)?;
    assert_eq!(
        all(&reader, first, &Filter::default())?,
        [entry(&a, 1, &shared)]
    );
    assert!(all(&reader, second, &Filter::default()).is_err());
    Ok(())
}

#[test]
fn git_details_replace_the_previous_snapshot_without_new_messages() -> Result<()> {
    let lab = lab();
    let source = log("one");
    let mut db = Writer::open(&lab.path)?;
    let id = save(
        &mut db,
        None,
        &source,
        Text::Append(&[entry(&source, 1, "river")]),
    )?;
    let mut current = details();
    current.git.branch = Some("maps".into());
    current.git.pull_requests.insert("example/maps#23".parse()?);
    let update = Save {
        chat: Some(id),
        details: &current,
        originals: &[],
        text: Text::Append(&[]),
        active: Default::default(),
    };
    assert!(db.save_changes(&update)?.1);
    assert!(!db.save_changes(&update)?.1);
    assert_eq!(db.chat(id)?.unwrap().details, current);
    db.save(&Save {
        details: &details(),
        ..update
    })?;
    assert_eq!(db.chat(id)?.unwrap().details, details());
    Ok(())
}

#[test]
fn a_stale_block_cannot_hide_a_later_append() -> Result<()> {
    let lab = lab();
    let a = log("a");
    let mut db = Writer::open(&lab.path)?;
    let chat = save(&mut db, None, &a, Text::Append(&[entry(&a, 1, "before")]))?;
    let raw = Connection::open(&lab.path)?;
    let stale: Vec<u8> = raw.query_row("SELECT body FROM blocks", [], |r| r.get(0))?;
    save(
        &mut db,
        Some(chat),
        &a,
        Text::Append(&[entry(&a, 2, "after")]),
    )?;
    raw.execute("UPDATE blocks SET body=?", [stale])?;
    assert!(all(&db, chat, &Filter::default()).is_err());
    assert!(save(&mut db, Some(chat), &a, Text::Replace(&[])).is_err());
    assert!(save(
        &mut db,
        Some(chat),
        &a,
        Text::Append(&[entry(&a, 3, "more")])
    )
    .is_err());
    Ok(())
}

#[test]
fn removing_the_last_shared_copy_releases_its_text() -> Result<()> {
    let lab = lab();
    let mut db = Writer::open(&lab.path)?;
    let text = "long shared message".repeat(30);
    let mut chats = vec![];
    for name in ["a", "b", "c"] {
        let source = log(name);
        let chat = save(
            &mut db,
            None,
            &source,
            Text::Append(&[entry(&source, 1, &text)]),
        )?;
        chats.push((chat, source));
    }
    let raw = Connection::open(&lab.path)?;
    for (chat, source) in &chats[..2] {
        save(&mut db, Some(*chat), source, Text::Replace(&[]))?;
        assert!(all(&db, *chat, &Filter::default())?.is_empty());
    }
    let (chat, source) = &chats[2];
    assert_eq!(
        all(&db, *chat, &Filter::default())?,
        [entry(source, 1, &text)]
    );
    save(&mut db, Some(*chat), source, Text::Replace(&[]))?;
    assert_eq!(
        raw.query_row("SELECT count(*) FROM texts", [], |r| r.get::<_, usize>(0))?,
        0
    );
    Ok(())
}
