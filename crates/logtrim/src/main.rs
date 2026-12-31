mod claude_fork;
mod clean;
mod compact;
mod config;
mod delete;
mod finished;
mod save;
mod selection;
mod t3_server;

use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use clap::{ArgGroup, Parser, Subcommand};
use clean::Cleaned;
use compact::{Compacted, Machine};
use config::DeleteMode;
use save::Saved;
use std::{env, path::Path, path::PathBuf, process::ExitCode, time::SystemTime};
use store::{App, Reader, Writer};

#[derive(Parser)]
#[command(version, about)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Manage your per-user yapstash settings
    #[command(subcommand)]
    Config(config::Action),
    /// Save new messages. With --delete, also clean up chats finished in T3 Code
    Sync(Sync),
    /// Rebuild the word index from the saved conversations without reading originals
    RebuildIndex {
        /// Another home folder, with --db
        #[arg(long, requires = "db")]
        home: Option<PathBuf>,
        /// An existing archive, with --home
        #[arg(long, requires = "home")]
        db: Option<PathBuf>,
    },
}

#[derive(clap::Args)]
#[command(group(ArgGroup::new("freeing").args(["delete", "report"]).multiple(true)))]
struct Sync {
    /// After saving, clean up chats settled or archived in T3 Code after the wait
    /// (default 2592000 seconds, or 30 days). Standalone logs stay on disk. By default, archive eligible
    /// Claude and Codex chats before deletion and compact idle OpenCode storage
    #[arg(long, value_enum, value_name = "MODE")]
    delete: Option<DeleteMode>,
    /// Preview cleanup using saved chats without making changes. Defaults to --delete providers
    #[arg(long)]
    report: bool,
    /// Delete at most this many chats, each with all it started, largest first.
    /// Deferred chats also wait for archiving in Claude and Codex. Skips OpenCode
    /// maintenance. Does not limit Codex guardian review cleanup
    #[arg(long, value_name = "N", requires = "freeing")]
    at_most: Option<usize>,
    /// Limit cleanup to the eligible chat with this original, such as t3:THREAD,
    /// claude:SESSION or codex:ID, with all it started. Repeatable. Skips OpenCode
    /// maintenance and Codex guardian review cleanup
    #[arg(long, value_name = "ORIGINAL", requires = "freeing")]
    only: Vec<store::SourceId>,
    /// With --report, list kept provider sessions or chats for the selected mode,
    /// with size, last use, reason, project and title separated by tabs
    #[arg(long, requires = "report")]
    stays: bool,
    /// Act as if it was this time, such as 2027-01-31T04:00:00Z
    #[arg(long, requires = "freeing")]
    now: Option<DateTime<Utc>>,
    /// Override the wait for finished chats, in whole seconds
    #[arg(long, requires = "freeing")]
    retention_seconds: Option<std::num::NonZeroU32>,
    /// Override the separate wait for Codex guardian reviews, in whole seconds (default 86400)
    #[arg(long, requires = "freeing")]
    guardian_review_seconds: Option<std::num::NonZeroU32>,
    /// Another home folder whose chats to save, with --db. Yours when left out
    #[arg(long, requires = "db")]
    home: Option<PathBuf>,
    /// The database of saved chats for that home folder. Created when missing
    #[arg(long, requires = "home")]
    db: Option<PathBuf>,
}

fn now() -> Result<i64> {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?;
    Ok(now.as_millis() as i64)
}

fn run() -> Result<ExitCode> {
    match Args::parse().command {
        Command::Config(action) => {
            config::run(action)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Sync(sync) => sync.run(),
        Command::RebuildIndex { home, db } => {
            let (_, path) = store::places(home, db)?;
            ensure!(path.is_file(), "no saved chats at {}", path.display());
            let unread = Writer::open(&path)?.rebuild_index()?;
            ensure!(
                unread == 0,
                "rebuilt the word index without {unread} unreadable blocks"
            );
            println!("Rebuilt the word index.");
            Ok(ExitCode::SUCCESS)
        }
    }
}

impl Sync {
    fn run(self) -> Result<ExitCode> {
        let Self {
            delete,
            report,
            at_most,
            only,
            stays,
            now,
            retention_seconds,
            guardian_review_seconds,
            home,
            db,
        } = self;
        let is_copy = home.is_some();
        let (home, db) = store::places(home, db)?;
        ensure!(home.is_dir(), "there is no folder {}", home.display());
        let path = config::path(&home, is_copy);
        let mut config = config::load(&path)?;
        if let Some(seconds) = retention_seconds {
            config.cleanup.retention_seconds = seconds;
        }
        if let Some(seconds) = guardian_review_seconds {
            config.cleanup.guardian_review_seconds = seconds;
        }
        config.delete = delete.unwrap_or_default();
        let cleanup = report || delete.is_some();
        if cleanup {
            let origin = if path.exists() {
                "Config"
            } else {
                "No file at"
            };
            println!(
                "Retention in seconds: finished chats {}, Codex guardian reviews {}. {origin}: {}",
                config.cleanup.retention_seconds,
                config.cleanup.guardian_review_seconds,
                path.display()
            );
        }
        if cleanup && !config.sources.exclude_projects.is_empty() {
            println!("Project exclusions skip guardian review cleanup and OpenCode maintenance.");
        }
        let now = now.map_or_else(self::now, |now| Ok(now.timestamp_millis()))?;
        let mut all_well = true;
        if report {
            let done =
                clean::report_only(&home, &Reader::open(&db)?, now, at_most, &only, &config)?;
            print_cleaned(&done, true, config.delete);
            if stays {
                print_stays(&done, config.delete);
            }
            all_well &= done.failed.is_empty();
        } else {
            let mut writer = Writer::open(&db)?;
            let (mut saved, mut done) = if delete.is_some() {
                let (saved, done) =
                    clean::run_only(&home, &mut writer, now, at_most, &only, &config)?;
                (saved, Some(done))
            } else {
                let stores = extract::open(&home)?;
                let selection =
                    selection::Selection::discover(&home, &writer, &stores, &config.sources)?;
                let saved =
                    save::run_with_priority(&mut writer, &stores, now, is_copy, &selection)?;
                (saved, None)
            };
            // Closing it moves everything into the main file.
            drop(writer);
            if let Some(done) = &mut done {
                saved.unknown.append(std::mem::take(&mut done.unknown));
            }
            print_saved(&saved, &db)?;
            all_well &= saved.failed.is_empty();
            if let Some(done) = done {
                print_cleaned(&done, false, config.delete);
                all_well &= done.failed.is_empty();
            }
        }
        if cleanup
            && only.is_empty()
            && at_most.is_none()
            && config.maintenance.compact_opencode
            && config.sources.opencode
            && config.sources.exclude_projects.is_empty()
        {
            let done = compact(&home, report)?;
            print_compacted(&done, report);
            all_well &= done.failed.is_empty();
        }
        Ok(match all_well {
            true => ExitCode::SUCCESS,
            false => ExitCode::FAILURE,
        })
    }
}

fn compact(home: &Path, report: bool) -> Result<Compacted> {
    let machine = Machine::this();
    if report {
        return compact::report(home, &machine);
    }
    // This needs a temporary file as large as the database. `/tmp` can be in memory, and the
    // free space is measured where the database is.
    let folder = home.join(delete::OPENCODE_DATABASE);
    env::set_var("SQLITE_TMPDIR", compact::folder(&folder));
    compact::run(home, &machine)
}

fn print_saved(saved: &Saved, db: &Path) -> Result<()> {
    println!(
        "Tracking {} chats across {} originals in {:.1} MB. T3 entries in chats awaiting cleanup: {}.",
        saved.chats,
        saved.originals,
        db.metadata().context("the saved chats")?.len() as f64 / 1e6,
        saved.entries
    );
    println!("Updated {} chat records.", saved.changed);
    if saved.gone > 0 {
        println!(
            "{} originals are gone. That was the last one for {} chats, which are kept as deleted \
             chats from now on.",
            saved.gone, saved.deleted
        );
    }
    for note in saved.notes.iter().cloned().chain(saved.unknown.notes()) {
        eprintln!("Note: {note}.");
    }
    for failure in &saved.failed {
        eprintln!("Not saved: {failure}");
    }
    Ok(())
}

fn print_stays(done: &Cleaned, mode: DeleteMode) {
    match mode {
        DeleteMode::Providers => println!(
            "Provider sessions that stay: MB, last used, app, sessions, reason, project, title"
        ),
        DeleteMode::ProvidersAndT3 => {
            println!("Chats that stay: MB, last used, app, chats, reason, project, title")
        }
    }
    let mut stays: Vec<_> = done.stays.iter().collect();
    stays.sort_by_key(|(_, f)| std::cmp::Reverse(f.in_files + f.in_databases));
    for (why, family) in stays {
        let day = DateTime::from_timestamp_millis(family.finished).unwrap_or_default();
        let details = &family.chat.details;
        let title = details.title.as_deref().unwrap_or_default();
        println!(
            "{:.1}\t{}\t{}\t{}\t{why}\t{}\t{}",
            (family.in_files + family.in_databases) as f64 / 1e6,
            day.format("%Y-%m-%d"),
            details.app.as_str(),
            match mode {
                DeleteMode::Providers => family.sessions,
                DeleteMode::ProvidersAndT3 => family.chats,
            },
            details.project.as_deref().unwrap_or_default(),
            title.lines().next().unwrap_or_default(),
        );
    }
}

fn print_cleaned(done: &Cleaned, report: bool, mode: DeleteMode) {
    let providers = mode == DeleteMode::Providers;
    let mb = |bytes: u64| bytes as f64 / 1e6;
    let mut families: Vec<_> = done.deleted.iter().collect();
    families.sort_by_key(|f| std::cmp::Reverse(f.in_files + f.in_databases));
    for family in &families {
        let day = DateTime::from_timestamp_millis(family.finished).unwrap_or_default();
        let title = family.chat.details.title.as_deref().unwrap_or_default();
        println!(
            "{:8.1} MB  {}  {:8}  {}{}",
            mb(family.in_files + family.in_databases),
            day.format("%Y-%m-%d"),
            family.chat.details.app.as_str(),
            title.lines().next().unwrap_or("(no title)"),
            if providers {
                match family.sessions {
                    1 => " (1 provider session)".into(),
                    n => format!(" ({n} provider sessions)"),
                }
            } else {
                match family.chats {
                    1 => String::new(),
                    n => format!(" (with {} it started)", n - 1),
                }
            }
        );
    }
    let partial = done.partial_threads > 0 || done.partial_sessions > 0;
    if providers {
        let sessions = done.partial_sessions + families.iter().map(|f| f.sessions).sum::<usize>();
        let noun = if sessions == 1 { "session" } else { "sessions" };
        let verb = match (report, sessions) {
            (true, _) => "would be",
            (false, 1) => "was",
            (false, _) => "were",
        };
        print!("{sessions} provider {noun} {verb} deleted. T3 Code threads stay.");
    } else {
        let chats: usize = families.iter().map(|f| f.chats).sum();
        let threads = done.partial_threads + families.iter().map(|f| f.threads).sum::<usize>();
        let resuming = families.iter().any(|f| f.threads != f.t3_chats);
        if partial || resuming || threads != chats {
            let noun = if threads == 1 { "thread" } else { "threads" };
            let verb = if report { "would delete" } else { "deleted" };
            println!("T3 Code {verb} {threads} {noun}.");
        }
        if partial || resuming {
            let verb = if report { "would finish" } else { "finished" };
            let noun = if chats == 1 { "chat" } else { "chats" };
            print!("Cleanup {verb} for {chats} {noun}.");
        } else {
            print!(
                "{chats} chats {} deleted, {} of them started by the person.",
                if report { "would be" } else { "were" },
                families.len(),
            );
        }
    }
    if partial && families.is_empty() {
        println!();
    } else {
        println!(
            " {} {:.1} MB in files and {:.1} MB inside databases, which use it again but don't get smaller.",
            if partial { "Completed groups freed" } else if report { "That would free" } else { "That freed" },
            mb(families.iter().map(|f| f.in_files).sum()),
            mb(families.iter().map(|f| f.in_databases).sum()),
        );
    }
    if providers && done.left > 0 {
        let noun = if done.left == 1 {
            "session"
        } else {
            "sessions"
        };
        println!(
            "Provider cleanup deferred to the next run for {} {noun}.",
            done.left
        );
    } else if done.left > 0 {
        println!(
            "{} more are due and {} left for the next run.",
            done.left,
            if report { "would be" } else { "were" }
        );
    }
    for (app, chats) in &done.archived {
        println!(
            "{chats} eligible chats {} archived in {}.",
            if report { "would be" } else { "were" },
            if *app == App::Codex {
                "Codex"
            } else {
                "Claude"
            }
        );
    }
    if done.reviews > 0 {
        println!(
            "{} reviews by Codex's guardian {} deleted. They are never saved.",
            done.reviews,
            if report { "would be" } else { "were" }
        );
    }
    let kept = done.kept.values().sum::<usize>();
    if providers && kept == 1 {
        println!("1 provider session stays:");
    } else if providers {
        println!("{kept} provider sessions stay:");
    } else if partial {
        let noun = if kept == 1 { "chat" } else { "chats" };
        println!("Cleanup was skipped or incomplete for {kept} {noun}:");
    } else {
        println!("{kept} chats stay:");
    }
    for (why, chats) in &done.kept {
        match done.kept_size.get(why) {
            Some(size) => println!("{chats:7}  {:9.1} MB  {why}", mb(*size)),
            None => println!("{chats:7}  {why}"),
        }
    }
    if !providers && done.before > 0 {
        println!("{} chats had been deleted before.", done.before);
    }
    for note in done.notes.iter().cloned().chain(done.unknown.notes()) {
        eprintln!("Note: {note}.");
    }
    for failure in &done.failed {
        if !report && (partial || !families.is_empty()) {
            eprintln!("Cleanup error: {failure}");
        } else {
            eprintln!("Not deleted: {failure}");
        }
    }
}

fn print_compacted(done: &Compacted, report: bool) {
    let mb = |bytes: u64| bytes as f64 / 1e6;
    if let Some(why) = &done.busy {
        println!(
            "OpenCode's files {} left alone, because {why}. The next run tries again.",
            if report { "would now be" } else { "were" }
        );
    }
    if let Some((before, after)) = done.database {
        println!(
            "OpenCode's database {} {:.1} MB{} {:.1} MB.",
            if report { "would be" } else { "is" },
            mb(after),
            if report {
                " or less, and is"
            } else {
                ", and was"
            },
            mb(before)
        );
    }
    for (project, bytes) in &done.snapshots {
        println!("{:8.1} MB  {project}", mb(*bytes));
    }
    if done.database.is_some() {
        println!(
            "The undo snapshots of {} projects without a session {} removed, with {:.1} MB.",
            done.snapshots.len(),
            if report { "would be" } else { "were" },
            mb(done.snapshots.iter().map(|(_, bytes)| bytes).sum())
        );
    }
    for note in &done.notes {
        println!("Note: {note}.");
    }
    for failure in &done.failed {
        eprintln!("Not removed: {failure}");
    }
}

fn main() -> ExitCode {
    run().unwrap_or_else(|e| {
        eprintln!("{e:#}");
        ExitCode::FAILURE
    })
}
