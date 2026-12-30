mod config;
mod finished;
mod save;
mod selection;

use anyhow::{ensure, Context, Result};
use clap::{Parser, Subcommand};
use save::Saved;
use std::{path::Path, path::PathBuf, process::ExitCode, time::SystemTime};
use store::Writer;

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
    /// Save new messages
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
struct Sync {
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
        let is_copy = self.home.is_some();
        let (home, db) = store::places(self.home, self.db)?;
        ensure!(home.is_dir(), "there is no folder {}", home.display());
        let config = config::load(&config::path(&home, is_copy))?;
        let mut writer = Writer::open(&db)?;
        let stores = extract::open(&home)?;
        let selection = selection::Selection::discover(&home, &writer, &stores, &config.sources)?;
        let saved = save::run_with_priority(&mut writer, &stores, now()?, is_copy, &selection)?;
        // Closing it moves everything into the main file.
        drop(writer);
        print_saved(&saved, &db)?;
        Ok(match saved.failed.is_empty() {
            true => ExitCode::SUCCESS,
            false => ExitCode::FAILURE,
        })
    }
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

fn main() -> ExitCode {
    run().unwrap_or_else(|e| {
        eprintln!("{e:#}");
        ExitCode::FAILURE
    })
}
