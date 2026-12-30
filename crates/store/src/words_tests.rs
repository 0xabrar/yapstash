use super::*;
use crate::{
    App, ChatKind, Details, Entry, EntryKind, Original, Pattern, Save, SourceId, Text, Tokens, Who,
    Writer,
};
use regex_syntax::hir::{ClassUnicode, ClassUnicodeRange};
use std::{collections::BTreeSet, path::PathBuf};

struct Lab {
    _dir: tempfile::TempDir,
    path: PathBuf,
    db: Writer,
}
impl Lab {
    fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("chats.db");
        Ok(Self {
            db: Writer::open(&path)?,
            path,
            _dir: dir,
        })
    }
    fn say(&mut self, log: &str, title: &str, said: &[(Who, EntryKind, &str)]) -> Result<i64> {
        let id = SourceId::new(App::Claude, log);
        let chat = self.db.chat_of(&id)?;
        let mut first = 0;
        if let Some(chat) = chat {
            self.db.scan(chat, &Default::default(), |_| {
                first += 1;
                Ok(true)
            })?;
        }
        let entries: Vec<_> = (said.iter().enumerate())
            .map(|(n, (who, kind, text))| Entry {
                native_id: None,
                reference: format!("{id}.L{}", first + n),
                time: (first + n) as i64,
                who: *who,
                to: None,
                kind: *kind,
                text: (*text).into(),
                queued: false,
                copied_from: None,
                same_as: vec![],
            })
            .collect();
        self.db.save(&Save {
            chat,
            details: &Details {
                app: App::Claude,
                kind: ChatKind::Main,
                started_by: None,
                git: Default::default(),
                title: Some(title.into()),
                project: None,
                provider: None,
                model: None,
                finished: None,
                tokens: Tokens::default(),
            },
            originals: &[Original {
                id: id.clone(),
                location: format!("/logs/{log}"),
                read_up_to: format!("{}", first + said.len()),
                tokens: Tokens::default(),
            }],
            text: Text::Append(&entries),
            active: Default::default(),
        })
    }
    fn human(&mut self, log: &str, text: &str) -> Result<i64> {
        self.say(log, "", &[(Who::Human, EntryKind::Message, text)])
    }
    fn matches(&self, text: &str) -> Result<Matches> {
        self.db.find(&Words::split(text)?)
    }
    fn exact(&self, chat: i64, filter: &Filter, with: bool) -> Result<Vec<String>> {
        let found = match with {
            true => self.db.exact(filter)?,
            false => None,
        };
        exact(&self.db, chat, filter, found.as_ref())
    }
    fn skips(&self, chat: i64, filter: &Filter) -> Result<bool> {
        let found = self.db.exact(filter)?;
        Ok(found.is_some_and(|f| !f.chats().contains(&chat)))
    }
    fn best(&self, chat: i64, text: &str) -> Result<(usize, Vec<String>)> {
        let matches = self.matches(text)?;
        let count = matches.most(chat, usize::MAX).unwrap_or(0);
        let mut all = vec![];
        let found = matches.with(chat, count);
        self.db
            .scan_found(chat, &Default::default(), Some(&found), |e| {
                all.push(e.text);
                Ok(true)
            })?;
        Ok((count, all))
    }
}

fn exact(db: &Reader, chat: i64, filter: &Filter, found: Option<&Found>) -> Result<Vec<String>> {
    let mut all = vec![];
    if found.is_some_and(|f| !f.chats().contains(&chat)) {
        return Ok(all);
    }
    db.scan_found(chat, filter, found, |e| {
        all.push(e.text);
        Ok(true)
    })?;
    Ok(all)
}
fn said(pattern: Pattern) -> Filter {
    Filter {
        kinds: vec![EntryKind::Message],
        pattern: Some(pattern),
        ..Filter::default()
    }
}
fn all_of(terms: &[&str]) -> Filter {
    said(Pattern::literal(terms, true).unwrap())
}
fn any_of(terms: &[&str]) -> Filter {
    said(Pattern::literal(terms, false).unwrap())
}

#[test]
fn letters_that_the_matcher_joins_are_the_same_in_the_index() -> Result<()> {
    let mut pairs = 0;
    for c in '\0'..=char::MAX {
        let mut same = ClassUnicode::new([ClassUnicodeRange::new(c, c)]);
        same.try_case_fold_simple().unwrap();
        for other in same.ranges().iter().flat_map(|r| r.start()..=r.end()) {
            if other == c || is_odd(c) || is_odd(other) {
                continue;
            }
            pairs += 1;
            let words = |c: char| tokens(&format!("a{c}b"));
            assert_eq!(words(c)?, words(other)?, "{c:?} {other:?}");
        }
    }
    assert!(pairs > 2000);
    Ok(())
}

#[test]
fn everything_that_matches_is_still_found() -> Result<()> {
    let texts = [
        "Widen the Next Photo button on the mobile version",
        "Die STRASSE nach \u{212a}öln, ſehr \u{1e9e} schön",
        "ΌΔΥΣΣΕΎΣ sails Σ σ ς \u{390} \u{1fd3} \u{fb05}\u{fb06}",
        "地図を描いてください 🗺️🧭",
        "crates/store_words.rs:42 don't --who=x cafe\u{301}s हिन्दी में",
        "İstanbul ıssız searching searched \"quoted\"",
        "\u{1c80}ода ВОДА вода \u{ab70}\u{13a0}",
    ];
    let mut terms = BTreeSet::new();
    for text in texts {
        let chars: Vec<char> = text.chars().collect();
        for start in 0..chars.len() {
            for end in (start + 1..=chars.len().min(start + 7)).chain([chars.len()]) {
                let part: String = chars[start..end].iter().collect();
                terms.extend([part.to_uppercase(), part.to_lowercase(), part]);
            }
        }
    }
    let mut lab = Lab::new()?;
    let chats: Vec<i64> = (texts.iter().enumerate())
        .map(|(n, text)| lab.human(&n.to_string(), text))
        .collect::<Result<_>>()?;
    let mut skipped = 0;
    for term in terms {
        let filter = all_of(&[&term]);
        let found = lab.db.exact(&filter)?;
        for chat in &chats {
            let expected = exact(&lab.db, *chat, &filter, None)?;
            let said = exact(&lab.db, *chat, &filter, found.as_ref())?;
            assert_eq!(said, expected, "{term:?}");
            skipped += usize::from(found.as_ref().is_some_and(|f| !f.chats().contains(chat)));
        }
    }
    assert!(skipped > 1000, "{skipped}");
    Ok(())
}

#[test]
fn a_chat_is_skipped_only_when_no_message_can_match() -> Result<()> {
    let mut lab = Lab::new()?;
    let chat = lab.say(
        "one",
        "Zebra",
        &[
            (
                Who::Human,
                EntryKind::Message,
                "Widen the next photo button",
            ),
            (Who::Human, EntryKind::Message, "Draw a map"),
            (Who::Injected, EntryKind::Message, "a quagmire"),
        ],
    )?;
    for (filter, skips) in [
        (all_of(&["quagmire"]), true),
        (all_of(&["zebra"]), true),
        (all_of(&["photo", "quagmire"]), true),
        (all_of(&["next photo"]), false),
        (all_of(&["photo", "widen"]), false),
        (all_of(&["photo", "map"]), true),
        (all_of(&["xt pho"]), false),
        (all_of(&["xt phi"]), true),
        (any_of(&["quagmire", "xylophone"]), true),
        (any_of(&["photo", "quagmire"]), false),
        (all_of(&["?!"]), false),
        (any_of(&["?!", "quagmire"]), false),
        (all_of(&["?!", "quagmire"]), true),
        (said(Pattern::regex(&["quagmire"], true)?), false),
    ] {
        let terms = format!("{:?}", filter.pattern.as_ref().unwrap().literals());
        assert_eq!(lab.skips(chat, &filter)?, skips, "{terms}");
    }
    for (kinds, who) in [
        (vec![], vec![]),
        (vec![EntryKind::Message], vec![Who::Injected]),
    ] {
        let filter = Filter {
            kinds,
            who,
            ..all_of(&["quagmire"])
        };
        assert!(!lab.exact(chat, &filter, true)?.is_empty());
        assert_eq!(
            lab.exact(chat, &filter, true)?,
            lab.exact(chat, &filter, false)?
        );
    }
    Ok(())
}

#[test]
fn notices_about_agents_and_damaged_records_are_known() -> Result<()> {
    let mut lab = Lab::new()?;
    let notice = "Delegated task harbour-survey is done";
    let cut = format!("{}\nhalf a line", crate::CUT_OFF);
    let one = lab.say(
        "one",
        "",
        &[
            (Who::Injected, EntryKind::Message, notice),
            (Who::Injected, EntryKind::Message, crate::DAMAGED),
            (Who::Injected, EntryKind::Message, &cut),
            (Who::Human, EntryKind::Message, crate::DAMAGED),
        ],
    )?;
    lab.human("two", "Draw a map")?;
    assert_eq!(lab.best(one, "harbour surveys")?, (2, vec![notice.into()]));
    assert_eq!(lab.exact(one, &all_of(&["harbour-s"]), true)?, [notice]);
    let damaged = lab.db.damaged()?;
    assert_eq!(*damaged.chats(), HashSet::from([one]));
    let found = exact(&lab.db, one, &Filter::default(), Some(&damaged))?;
    assert_eq!(found, [crate::DAMAGED, &cut]);
    Ok(())
}

#[test]
fn what_was_saved_after_the_index_is_not_ruled_out() -> Result<()> {
    let mut lab = Lab::new()?;
    let chat = lab.human("one", "Draw a map")?;
    let harbour = all_of(&["harbour"]);
    assert!(lab.skips(chat, &harbour)?);
    let before = lab.db.exact(&harbour)?.unwrap();

    lab.human("one", "Paint the harbour")?;
    let new = lab.human("two", "The harbour is painted")?;
    for (chat, text) in [(chat, "Paint the harbour"), (new, "The harbour is painted")] {
        assert_eq!(lab.exact(chat, &harbour, true)?, [text]);
    }
    let mut late = 0;
    lab.db.scan_found(chat, &harbour, Some(&before), |_| {
        late += 1;
        Ok(true)
    })?;
    assert_eq!(late, 1);
    Ok(())
}

#[test]
fn very_long_words_and_words_with_many_forms_hide_nothing() -> Result<()> {
    let mut lab = Lab::new()?;
    let blob = format!("start{}needle{}", "x".repeat(40_000), "y".repeat(9));
    let one = lab.human("one", &blob)?;
    let many: Vec<String> = (0..MAX_SPELLINGS_PER_PART + 50)
        .map(|n| format!("form{n}a"))
        .collect();
    let two = lab.human("two", &many.join(" "))?;
    let three = lab.human("three", "Draw a map")?;
    assert_eq!(lab.exact(one, &all_of(&["needley"]), true)?.len(), 1);
    assert!(!lab.skips(three, &all_of(&["form"]))?);
    assert_eq!(lab.exact(two, &all_of(&["form"]), true)?.len(), 1);
    assert!(lab.skips(three, &all_of(&["form", "form7a"]))?);
    assert_eq!(lab.exact(two, &all_of(&["form", "form7a"]), true)?.len(), 1);
    Ok(())
}

#[test]
fn messages_are_found_by_how_many_of_the_words_they_have() -> Result<()> {
    let mut lab = Lab::new()?;
    let chat = lab.say(
        "one",
        "Searching for a harbour",
        &[
            (Who::Human, EntryKind::Message, "Draw the MAPS of a harbour"),
            (Who::Agent, EntryKind::Message, "The map is drawn"),
            (Who::Injected, EntryKind::Message, "harbour map zebra"),
        ],
    )?;
    let other = lab.human("two", "Paint a bridge")?;
    let all = ["Draw the MAPS of a harbour".to_owned()];
    assert_eq!(lab.best(chat, "map, harbour!")?, (2, all.to_vec()));
    assert_eq!(lab.best(chat, "map")?.1.len(), 2);
    assert_eq!(lab.best(chat, "zebra")?.0, 0);

    let matches = lab.matches("harbour search map bridge")?;
    assert_eq!(matches.chats(), HashSet::from([chat, other]));
    assert_eq!((matches.title(chat), matches.title(other)), (2, 0));
    assert_eq!(matches.most(chat, 2), Some(1));
    assert_eq!(matches.most(chat, 1), None);
    assert_eq!(matches.rarest.last().unwrap(), "map");
    Ok(())
}

#[test]
fn a_text_is_found_by_each_of_its_own_words() -> Result<()> {
    let texts = [
        "Die STRASSE nach Köln, sehr schön (naïve cafe\u{301})",
        "हिन्दी में खोज कीजिए",
        "ΌΔΥΣΣΕΎΣ sails; İstanbul_ıssız",
        "crates/store/src/words.rs:42 --who \"human\" don't",
        "地図を描いてください 🗺️ ok",
    ];
    let mut lab = Lab::new()?;
    let chats: Vec<i64> = (texts.iter().enumerate())
        .map(|(n, text)| lab.human(&n.to_string(), text))
        .collect::<Result<_>>()?;
    for (chat, text) in chats.into_iter().zip(texts) {
        let words = Words::split(text)?;
        assert!(words.len() > 1, "{words:?}");
        assert_eq!(lab.best(chat, text)?, (words.len(), vec![text.to_owned()]));
    }
    assert!(Words::split(" -- ?! 🗺️")?.is_empty());
    Ok(())
}

#[test]
fn forms_of_one_word_count_once() -> Result<()> {
    assert_eq!(
        Words::split("Maps map mapping, rollback MAPPED")?,
        ["maps", "rollback"]
    );
    let mut lab = Lab::new()?;
    let chat = lab.human("one", "a map")?;
    assert_eq!(lab.best(chat, "maps map mapped rollback")?.0, 1);
    Ok(())
}

#[test]
fn a_word_is_shown_where_the_index_found_it() -> Result<()> {
    let place = |text: &str, words: &[&str]| -> Result<Option<String>> {
        let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        Ok(Words::place(text, &words)?.map(|at| text[at..].to_owned()))
    };
    let text = "Le Café \u{e000} has store_words, and we searched the map";
    for (words, at) in [
        (&["cafe"][..], "Café"),
        (&["searching"], "searched"),
        (&["word"], "words,"),
        (&["zebra", "maps", "cafe"], "map"),
    ] {
        assert!(place(text, words)?.unwrap().starts_with(at), "{words:?}");
    }
    assert_eq!(place(text, &["zebra"])?, None);
    Ok(())
}

#[test]
fn a_place_in_a_long_text_is_found_without_marking_every_match() -> Result<()> {
    let text = format!(
        "{} né\u{301}edle {}",
        "é error ".repeat(200_000),
        "needle ".repeat(9)
    );
    let start = std::time::Instant::now();
    let at = Words::place(&text, &["needle".into(), "error".into()])?.unwrap();
    assert!(text[at..].starts_with("né\u{301}edle needle"));
    assert_eq!(Words::place(&text, &["error".into()])?, Some(3));
    assert!(start.elapsed().as_secs() < 20);
    Ok(())
}

#[test]
fn a_block_that_grew_in_many_saves_is_one_part() -> Result<()> {
    let mut lab = Lab::new()?;
    let texts: Vec<String> = (0..6).map(|n| format!("river number{n}")).collect();
    let chat = lab.human("one", "Draw a map")?;
    for text in &texts {
        lab.human("two", "Paint a bridge")?;
        lab.human("one", text)?;
    }
    assert_eq!(lab.best(chat, "river")?.1, texts);
    for (n, text) in texts.iter().enumerate() {
        assert_eq!(
            lab.best(chat, &format!("river number{n}"))?,
            (2, vec![text.clone()])
        );
    }
    let sql = "UPDATE blocks SET body=x'00' WHERE chat_id=?";
    lab.db.db.execute(sql, [chat])?;
    assert_eq!(lab.db.rebuild_index()?, 1);
    Ok(())
}

#[test]
fn save_and_rebuild_are_atomic_for_readers() -> Result<()> {
    let mut lab = Lab::new()?;
    let chat = lab.human("one", "Draw a river")?;
    let old = Reader::open(&lab.path)?;
    lab.human("one", "Paint the bridge")?;
    assert_eq!(lab.matches("bridge")?.most(chat, 9), Some(1));
    let saved = Reader::open(&lab.path)?;
    lab.db
        .db
        .execute_batch("DROP TABLE said; DROP TABLE titles")?;
    assert!(lab.matches("bridge").is_err());
    let error = lab.human("one", "Another message").unwrap_err();
    assert!(
        error.to_string().contains("logtrim rebuild-index"),
        "{error:#}"
    );
    for _ in 0..2 {
        assert_eq!(lab.db.rebuild_index()?, 0);
        assert_eq!(lab.best(chat, "bridge")?.1, ["Paint the bridge"]);
    }
    assert!(old.find(&["bridge".into()])?.chats().is_empty());
    assert_eq!(saved.find(&["bridge".into()])?.most(chat, 9), Some(1));
    assert_eq!(old.find(&["river".into()])?.most(chat, 9), Some(1));
    Ok(())
}

#[test]
fn index_failure_rolls_back_messages_title_and_checkpoint() -> Result<()> {
    let mut lab = Lab::new()?;
    let chat = lab.say("one", "Map", &[(Who::Human, EntryKind::Message, "A river")])?;
    let before = lab.db.sources_of(chat)?;
    lab.db.db.execute_batch(
        "CREATE TRIGGER stop BEFORE INSERT ON whole
        BEGIN SELECT RAISE(ABORT,'index write failed'); END;",
    )?;
    assert!(lab
        .say(
            "one",
            "Harbour",
            &[(Who::Human, EntryKind::Message, "A bridge")]
        )
        .is_err());
    assert_eq!(lab.db.sources_of(chat)?, before);
    assert_eq!(
        lab.db.chat(chat)?.unwrap().details.title.as_deref(),
        Some("Map")
    );
    assert!(lab.matches("bridge")?.chats().is_empty());
    assert!(lab.exact(chat, &all_of(&["bridge"]), false)?.is_empty());
    assert!(lab.db.rebuild_index().is_err());
    assert_eq!(lab.best(chat, "river")?.1, ["A river"]);
    lab.db.db.execute_batch("DROP TRIGGER stop")?;
    lab.human("one", "A bridge")?;
    assert_eq!(lab.best(chat, "bridge")?.1, ["A bridge"]);
    Ok(())
}

#[test]
fn text_that_could_not_be_read_is_counted_and_tried_again() -> Result<()> {
    let mut lab = Lab::new()?;
    let one = lab.human("one", "Draw a river")?;
    let sql = "SELECT body FROM blocks WHERE chat_id=?";
    let good: Vec<u8> = lab.db.db.query_row(sql, [one], |r| r.get(0))?;
    let store = |lab: &Lab, body: &[u8]| {
        let sql = "UPDATE blocks SET body=? WHERE chat_id=?";
        lab.db.db.execute(sql, (body, one))
    };
    store(&lab, b"\0")?;
    assert_eq!(lab.db.rebuild_index()?, 1);
    assert_eq!(lab.db.retry_unread()?, 1);
    let matches = lab.matches("river")?;
    assert_eq!((matches.unread_blocks, matches.chats().len()), (1, 0));
    assert!(!lab.skips(one, &all_of(&["bridge"]))?);
    assert!(lab.exact(one, &all_of(&["bridge"]), true).is_err());
    store(&lab, &good)?;
    assert_eq!(lab.db.retry_unread()?, 0);
    assert_eq!(lab.matches("river")?.unread_blocks, 0);
    assert_eq!(lab.best(one, "river")?.1, ["Draw a river"]);
    Ok(())
}

#[test]
fn a_save_adds_what_is_new_and_follows_titles() -> Result<()> {
    let mut lab = Lab::new()?;
    let one = lab.say(
        "one",
        "Maps",
        &[(Who::Human, EntryKind::Message, "Draw a river")],
    )?;
    let two = lab.human("two", "Draw a bridge")?;
    let sql = "UPDATE blocks SET body=x'00' WHERE chat_id=?";
    lab.db.db.execute(sql, [two])?;
    lab.say(
        "one",
        "Harbours",
        &[(Who::Human, EntryKind::Message, "Paint the river")],
    )?;
    assert_eq!(lab.best(one, "river")?.1.len(), 2);
    assert_eq!(lab.best(one, "paint river")?.1, ["Paint the river"]);
    assert_eq!(lab.matches("bridge")?.chats(), HashSet::from([two]));
    assert_eq!(lab.matches("harbour")?.title(one), 1);
    assert!(lab.matches("map")?.chats().is_empty());
    lab.db.rebuild_index()?;
    assert_eq!(lab.best(one, "river")?.1.len(), 2);
    Ok(())
}

#[test]
fn a_chat_that_joined_another_is_found_there() -> Result<()> {
    let mut lab = Lab::new()?;
    let (one, two) = (
        lab.human("one", "Draw a river")?,
        lab.human("two", "Paint the bridge")?,
    );
    let mut entries = vec![];
    for chat in [one, two] {
        lab.db.scan(chat, &Default::default(), |e| {
            entries.push(e);
            Ok(true)
        })?;
    }
    let details = lab.db.chat(one)?.unwrap().details;
    let original = |log: &str| Original {
        id: SourceId::new(App::Claude, log),
        location: format!("/logs/{log}"),
        read_up_to: "1".into(),
        tokens: Tokens::default(),
    };
    lab.db.save(&Save {
        chat: Some(one),
        details: &details,
        originals: &[original("one"), original("two")],
        text: Text::Replace(&entries),
        active: Default::default(),
    })?;
    assert_eq!(lab.best(one, "bridge")?.1, ["Paint the bridge"]);
    assert_eq!(lab.matches("bridge")?.chats(), HashSet::from([one]));
    Ok(())
}

#[test]
fn title_only_changes_and_rewinds_keep_other_spellings() -> Result<()> {
    let mut lab = Lab::new()?;
    let one = lab.human("one", "bridges downstream")?;
    let two = lab.human("two", "bridges")?;
    lab.say("one", "Harbours", &[])?;
    assert_eq!(lab.matches("harbour")?.title(one), 1);
    lab.say("one", "", &[])?;
    assert_eq!(lab.matches("harbour")?.title(one), 0);
    for (chat, log) in [(two, "two"), (one, "one")] {
        let source = SourceId::new(App::Claude, log);
        lab.db.save(&Save {
            chat: Some(chat),
            details: &lab.db.chat(chat)?.unwrap().details,
            originals: &[Original {
                id: source,
                location: format!("/logs/{log}"),
                read_up_to: "0".into(),
                tokens: Tokens::default(),
            }],
            text: Text::Replace(&[]),
            active: Default::default(),
        })?;
        assert!(lab.matches("bridge")?.most(chat, 2).is_none());
        if chat == two {
            assert_eq!(
                lab.exact(one, &all_of(&["dges"]), true)?,
                ["bridges downstream"]
            );
        }
    }
    assert_eq!(
        lab.db
            .db
            .query_row("SELECT count(*) FROM whole", [], |r| r.get::<_, usize>(0))?,
        0
    );
    lab.human("two", "winds")?;
    assert_eq!(lab.best(two, "wind")?.1, ["winds"]);
    assert!(lab.matches("bridge")?.chats().is_empty());
    Ok(())
}

#[test]
fn rewriting_a_chat_replaces_its_words_and_rejects_stale_hits() -> Result<()> {
    let mut lab = Lab::new()?;
    let chat = lab.human("first", "obsolete")?;
    let other = lab.human("other", "untouched")?;
    let before = Reader::open(&lab.path)?;
    let source = lab.db.sources_of(chat)?.pop().unwrap();
    let mut entries = vec![];
    lab.db.scan(chat, &Filter::default(), |mut e| {
        e.text = "replacement".into();
        entries.push(e);
        Ok(true)
    })?;
    let details = lab.db.chat(chat)?.unwrap().details;
    let originals = [Original {
        id: source.id,
        location: source.location,
        read_up_to: source.read_up_to,
        tokens: source.tokens,
    }];
    for current in [entries.as_slice(), &[]] {
        let old_hits = lab.matches("untouched")?.with(other, 1);
        lab.db.save(&Save {
            chat: Some(chat),
            details: &details,
            originals: &originals,
            text: Text::Replace(current),
            active: Default::default(),
        })?;

        assert!(lab
            .db
            .scan_found(other, &Filter::default(), Some(&old_hits), |_| Ok(true))
            .is_err());
        assert!(before.find(&["obsolete".into()])?.chats().contains(&chat));
        assert!(!lab.matches("obsolete")?.chats().contains(&chat));
        assert_eq!(
            lab.matches("replacement")?.chats().contains(&chat),
            !current.is_empty()
        );
        assert_eq!(lab.best(other, "untouched")?.0, 1);
        for term in ["obsolete", "replacement"] {
            let filter = said(Pattern::literal(&[term], true)?);
            assert_eq!(
                lab.exact(chat, &filter, true)?,
                lab.exact(chat, &filter, false)?
            );
        }
    }
    Ok(())
}
