use crate::config::Sources;
use anyhow::{ensure, Result};
use extract::{Found, Originals, Reading};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use store::{App, Reader, SourceId};

#[derive(Default)]
pub struct Selection {
    allowed: Option<HashSet<SourceId>>,
    disabled: HashSet<App>,
    projects: Vec<PathBuf>,
    parents: HashMap<String, String>,
    pub failed: Vec<String>,
    pub notes: Vec<String>,
}

impl Selection {
    pub fn includes(&self, id: &SourceId) -> bool {
        self.allowed.as_ref().is_none_or(|ids| ids.contains(id))
    }

    pub fn enabled(&self, app: App) -> bool {
        !self.disabled.contains(&app)
    }

    pub fn matches_project(&self, project: Option<&str>) -> bool {
        self.projects.iter().any(|p| matches(p, project))
    }

    pub fn excludes_claude(&self, found: &Found) -> bool {
        found.id.store == App::Claude
            && self.projects.iter().any(|p| {
                extract::claude_project_matches(Path::new(&found.location), p).unwrap_or(true)
            })
    }

    pub fn read(
        &self,
        store: &dyn Originals,
        found: &Found,
        cursor: Option<&str>,
        db: &Reader,
    ) -> Result<Reading> {
        if !matches!(found.id.store, App::Claude | App::Codex) {
            return store.read_for_archive(found, cursor, db);
        }
        let mut metadata = store.log_metadata(found)?;
        if found.id.store == App::Codex {
            if let Some(parent) = self.parents.get(&found.id.id) {
                let parent = SourceId::new(App::Codex, parent);
                ensure!(
                    metadata.started_by.as_ref().is_none_or(|p| *p == parent),
                    "Codex and the rollout disagree about the parent of {}",
                    found.id
                );
                metadata.started_by = Some(parent);
                metadata.kind = store::ChatKind::Subagent;
            }
        }
        Ok(metadata.into())
    }

    pub fn discover(
        home: &Path,
        db: &Reader,
        stores: &[Box<dyn Originals>],
        sources: &Sources,
    ) -> Result<Self> {
        let disabled = [App::T3, App::Claude, App::Codex, App::OpenCode]
            .into_iter()
            .filter(|app| !sources.enabled(*app))
            .collect();
        let projects = sources
            .exclude_projects
            .iter()
            .map(|s| {
                let path = Path::new(s);
                path.strip_prefix("~")
                    .map(|p| home.join(p))
                    .unwrap_or_else(|_| path.to_owned())
            })
            .collect();
        let mut result = Self {
            disabled,
            projects,
            ..Self::default()
        };
        if sources.codex {
            match crate::finished::codex_parents(home) {
                Ok(parents) => result.parents = parents,
                Err(e) => {
                    result.disabled.insert(App::Codex);
                    result
                        .failed
                        .push(format!("cannot check Codex relationships: {e:#}"));
                }
            }
        }
        if result.disabled.is_empty() && result.projects.is_empty() {
            return Ok(result);
        }
        let mut matched = HashSet::new();
        let mut uncertain = vec![];
        let mut excludes = |project: Option<&str>, claude: Option<&Path>| {
            let mut found = false;
            for (i, path) in result.projects.iter().enumerate() {
                let excluded = claude.is_some_and(|log| {
                    extract::claude_project_matches(log, path).unwrap_or_else(|| {
                        uncertain.push(format!(
                            "excluding {} because its Claude folder may belong to {} and the working directory is unclear",
                            log.display(), path.display()
                        ));
                        true
                    })
                });
                if matches(path, project) || excluded {
                    matched.insert(i);
                    found = true;
                }
            }
            found
        };

        let mut links = HashMap::<SourceId, Vec<SourceId>>::new();
        let mut link = |a: &SourceId, b: &SourceId| {
            links.entry(a.clone()).or_default().push(b.clone());
            links.entry(b.clone()).or_default().push(a.clone());
        };
        let mut excluded = vec![];
        let mut allowed = HashSet::new();
        let mut first = HashMap::new();
        let mut cursors = HashMap::new();
        for source in db.sources()? {
            let id = source.id;
            if let Some(other) = first.insert(source.chat, id.clone()) {
                link(&id, &other);
            }
            allowed.insert(id.clone());
            cursors.insert(id, source.read_up_to);
        }
        for chat in db.chats()? {
            let Some(id) = first.get(&chat.id) else {
                continue;
            };
            if excludes(chat.details.project.as_deref(), None) {
                excluded.push(id.clone());
            }
            if let Some(parent) = chat.details.started_by.and_then(|p| first.get(&p)) {
                link(id, parent);
            }
        }

        for (child, parent) in &result.parents {
            link(
                &SourceId::new(App::Codex, child),
                &SourceId::new(App::Codex, parent),
            );
        }
        for store in stores {
            let names_provider_logs = store.store() == App::T3;
            if !result.enabled(store.store()) && !names_provider_logs {
                continue;
            }
            let all = match store.list_with_copies() {
                Ok((all, copies)) => all.into_iter().chain(copies),
                Err(e) => {
                    result.disabled.insert(store.store());
                    result.failed.push(format!(
                        "cannot check exclusions for {}: {e:#}",
                        store.store()
                    ));
                    continue;
                }
            };
            for found in all {
                let id = &found.id;
                allowed.insert(id.clone());

                let cursor = cursors.get(id).map(String::as_str);
                let reading = match result.read(&**store, &found, cursor, db) {
                    Ok(reading) => reading,
                    Err(e) => {
                        excluded.push(id.clone());
                        result
                            .failed
                            .push(format!("cannot check exclusions for {id}: {e:#}"));
                        continue;
                    }
                };
                let about = reading.about;
                if excludes(
                    about.project.as_deref(),
                    (id.store == App::Claude).then(|| Path::new(&found.location)),
                ) {
                    excluded.push(id.clone());
                }
                for other in about
                    .same_chat
                    .iter()
                    .chain(about.started_by.iter())
                    .chain(reading.split_from.iter())
                {
                    link(id, other);
                }
            }
        }
        result.notes.extend(uncertain);
        for (i, name) in sources.exclude_projects.iter().enumerate() {
            if !matched.contains(&i) {
                result
                    .notes
                    .push(format!("no recorded project matches exclusion {name:?}"));
            }
        }
        for id in allowed.iter().chain(links.keys()) {
            if !result.enabled(id.store) {
                excluded.push(id.clone());
            }
        }
        while let Some(id) = excluded.pop() {
            allowed.remove(&id);
            if let Some(others) = links.remove(&id) {
                excluded.extend(others);
            }
        }
        result.allowed = Some(allowed);
        Ok(result)
    }
}

fn matches(filter: &Path, project: Option<&str>) -> bool {
    project.is_some_and(|s| {
        if filter.is_absolute() {
            Path::new(s).starts_with(filter)
        } else {
            filter.as_os_str() == s
        }
    })
}
