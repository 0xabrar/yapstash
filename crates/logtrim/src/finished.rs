use anyhow::{Context, Result};
use extract::database::Database;
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};

pub fn codex_parents(home: &Path) -> Result<HashMap<String, String>> {
    let mut parents = HashMap::new();
    if let Some(path) = codex_state(home)? {
        if let Some(db) = Database::at(path)? {
            db.read(|db| read_parents(db, &mut parents))?;
        }
    }
    Ok(parents)
}

fn read_parents(db: &rusqlite::Connection, parents: &mut HashMap<String, String>) -> Result<()> {
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='thread_spawn_edges')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        let mut edges =
            db.prepare("SELECT child_thread_id, parent_thread_id FROM thread_spawn_edges")?;
        for edge in edges.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
            let (child, parent) = edge?;
            parents.insert(child, parent);
        }
    }
    Ok(())
}

pub fn codex_state(home: &Path) -> Result<Option<PathBuf>> {
    let folder = home.join(".codex");
    let version = |name: &str| -> Option<u32> {
        let version = name.strip_prefix("state_")?.strip_suffix(".sqlite")?;
        version.parse().ok()
    };
    let names = names(&folder)?;
    let newest = names.iter().filter_map(|n| Some((version(n)?, n))).max();
    Ok(newest.map(|(_, name)| folder.join(name)))
}

fn names(folder: &Path) -> Result<Vec<String>> {
    let files = match fs::read_dir(folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        files => files.with_context(|| format!("cannot read {}", folder.display()))?,
    };
    let names = files.map(|f| Ok(f?.file_name().to_string_lossy().into_owned()));
    names.collect()
}
