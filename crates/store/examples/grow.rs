use anyhow::{ensure, Context, Result};
use std::{fmt::Write, path::PathBuf, time::Instant};
use store::{
    App, ChatKind, Details, Entry, EntryKind, Original, Save, SourceId, Text, Tokens, Who, Writer,
};

const WORDS: f64 = 60_000.0;

struct Random(u64);
impl Random {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (x ^ (x >> 31)) as f64 / 2f64.powi(64)
    }
    fn word(&mut self, text: &mut String) {
        let mut number = WORDS.powf(self.next()) as usize;
        while number > 0 {
            text.push_str(["ka", "ro", "mi", "tes", "lun", "va", "so", "pi"][number % 8]);
            number /= 8;
        }
        text.push(' ');
    }
}

fn entries(source: &SourceId, first: usize, words: usize, random: &mut Random) -> Vec<Entry> {
    let mut left = words.max(1);
    let mut all = vec![];
    while left > 0 {
        let count = left.min(120);
        left -= count;
        let mut text = String::new();
        (0..count).for_each(|_| random.word(&mut text));
        let n = first + all.len();
        all.push(Entry {
            native_id: None,
            reference: format!("{source}.L{n}"),
            time: 1_700_000_000_000 + (random.next() * 1e10) as i64,
            who: [Who::Human, Who::Agent][n % 2],
            to: None,
            kind: EntryKind::Message,
            text,
            queued: false,
            copied_from: None,
            same_as: vec![],
        });
    }
    all
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mut next = || args.next().context("give FILE CHATS WORDS");
    let path = PathBuf::from(next()?);
    let (chats, median_words): (usize, f64) = (next()?.parse()?, next()?.parse()?);
    ensure!(!path.exists(), "{} exists already", path.display());

    let mut random = Random(1);
    let mut db = Writer::open(&path)?;
    let mut save = |db: &mut Writer, chat, n: usize, first, words| -> Result<i64> {
        let mut id = String::new();
        write!(id, "{:016x}-{n}", n.wrapping_mul(0x9e37_79b9_7f4a_7c15))?;
        let id = SourceId::new(App::Claude, id);
        let entries = entries(&id, first, words, &mut random);
        db.save(&Save {
            chat,
            details: &Details {
                app: App::Claude,
                kind: ChatKind::Main,
                started_by: None,
                git: Default::default(),
                title: Some(format!("Chat {n}")),
                project: Some("/code/project".into()),
                provider: None,
                model: None,
                finished: None,
                tokens: Tokens::default(),
            },
            originals: &[Original {
                id: id.clone(),
                location: format!("/logs/{n}.jsonl"),
                read_up_to: format!("{{\"line\":{first}}}"),
                tokens: Tokens::default(),
            }],
            text: Text::Append(&entries),
            active: Default::default(),
        })
    };
    let start = Instant::now();
    let mut ids = vec![];
    let mut spread = Random(2);
    for n in 0..chats {
        let size = median_words * 100f64.powf(spread.next().powi(4) - 0.0625);
        ids.push(save(&mut db, None, n, 0, size as usize)?);
    }
    db.set_saved_at(1)?;
    drop(db);
    println!(
        "{chats} chats in {:.0} MB. Saved and indexed in {:.1} s.",
        path.metadata()?.len() as f64 / 1e6,
        start.elapsed().as_secs_f64()
    );

    let mut db = Writer::open(&path)?;
    let mut took = vec![];
    for at in 0..50 {
        let start = Instant::now();
        for i in 0..20 {
            let n = (at * 20 + i) * 7 % chats;
            save(&mut db, Some(ids[n]), n, 1_000_000 + at * 1000, 200)?;
        }
        db.set_saved_at(at as i64 + 2)?;
        took.push(1000.0 * start.elapsed().as_secs_f64());
    }
    took.sort_by(f64::total_cmp);
    println!(
        "Saving and indexing additions to 20 chats: median {:.1} ms, longest of {} {:.1} ms.",
        took[took.len() / 2],
        took.len(),
        took[took.len() - 1]
    );
    Ok(())
}
