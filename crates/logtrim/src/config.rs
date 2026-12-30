use anyhow::{ensure, Context, Result};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::{self, Write},
    num::NonZeroU32,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
};
use store::App;

#[derive(Subcommand)]
pub enum Action {
    /// Create a configuration file with the defaults, without replacing an existing file
    Init,
    /// Print the effective settings and where they come from
    Show,
    /// Edit a temporary copy with VISUAL or EDITOR and install it only if valid
    Edit,
    /// Validate the file, or confirm the defaults if there is no file
    Check,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    #[serde(skip)]
    pub delete: DeleteMode,
    pub cleanup: Cleanup,
    pub sources: Sources,
    pub maintenance: Maintenance,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum DeleteMode {
    /// Delete eligible Claude, Codex and OpenCode sessions. Keep all T3 Code threads
    #[default]
    Providers,
    /// Also delete eligible T3 Code threads
    ProvidersAndT3,
}

impl DeleteMode {
    pub fn includes(self, app: App) -> bool {
        self == Self::ProvidersAndT3 || app != App::T3
    }
}

#[derive(Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cleanup {
    pub retention_seconds: NonZeroU32,
    pub guardian_review_seconds: NonZeroU32,
}

impl Default for Cleanup {
    fn default() -> Self {
        Self {
            retention_seconds: NonZeroU32::new(2_592_000).unwrap(),
            guardian_review_seconds: NonZeroU32::new(86_400).unwrap(),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sources {
    pub t3: bool,
    pub claude: bool,
    pub codex: bool,
    pub opencode: bool,
    pub exclude_projects: Vec<String>,
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            t3: true,
            claude: true,
            codex: true,
            opencode: true,
            exclude_projects: vec![],
        }
    }
}

impl Sources {
    pub fn enabled(&self, app: App) -> bool {
        match app {
            App::T3 => self.t3,
            App::Claude => self.claude,
            App::Codex => self.codex,
            App::OpenCode => self.opencode,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Maintenance {
    pub archive_finished_chats: bool,
    pub compact_opencode: bool,
}

impl Default for Maintenance {
    fn default() -> Self {
        Self {
            archive_finished_chats: true,
            compact_opencode: true,
        }
    }
}

pub fn path(home: &Path, copy: bool) -> PathBuf {
    let same_home = || {
        store::own_home()
            .ok()
            .and_then(|p| p.canonicalize().ok())
            .is_some_and(|p| Some(p) == home.canonicalize().ok())
    };
    let base = if copy && !same_home() {
        None
    } else {
        env::var_os("XDG_CONFIG_HOME")
    };
    base.map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("yapstash/config.toml")
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(data) => Ok(Some(data)),
        Err(e)
            if e.kind() == io::ErrorKind::NotFound
                && fs::symlink_metadata(path)
                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn parse(text: &str) -> Result<Config> {
    let config: Config = toml::from_str(text)?;
    ensure!(
        config
            .sources
            .exclude_projects
            .iter()
            .all(|p| !p.trim().is_empty()),
        "exclude_projects must contain only nonempty project names or paths"
    );
    for project in &config.sources.exclude_projects {
        ensure!(
            !project.starts_with('~') || project == "~" || project.starts_with("~/"),
            "use ~/ or an absolute path in exclude_projects"
        );
        ensure!(
            !Path::new(project)
                .components()
                .any(|c| c == std::path::Component::ParentDir),
            "spell out project paths without .. in exclude_projects"
        );
    }
    Ok(config)
}

pub fn load(path: &Path) -> Result<Config> {
    parse(&read(path)?.unwrap_or_default()).with_context(|| format!("invalid {}", path.display()))
}

fn write(path: &Path, edit: bool) -> Result<()> {
    let prior = read(path)?;
    ensure!(edit || prior.is_none(), "{} already exists", path.display());
    ensure!(
        !path.is_symlink(),
        "edit the target of {} directly",
        path.display()
    );
    let dir = path.parent().context("missing config directory")?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let mut tmp = tempfile::Builder::new().suffix(".toml").tempfile_in(dir)?;
    let defaults = format!(
        "# Use --delete providers or --delete providers-and-t3 with logtrim sync. Both waits are in whole seconds.\n{}",
        toml::to_string_pretty(&Config::default())?
    );
    tmp.write_all(prior.as_deref().unwrap_or(&defaults).as_bytes())?;
    if edit {
        let editor = ["VISUAL", "EDITOR"]
            .iter()
            .filter_map(|key| env::var(key).ok())
            .find(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "vi".into());
        let args = shlex::split(&editor).context("invalid editor command")?;
        let (command, flags) = args.split_first().context("empty editor command")?;
        let status = Command::new(command)
            .args(flags)
            .arg(tmp.path())
            .status()
            .with_context(|| format!("cannot run {editor}"))?;
        ensure!(status.success(), "editor failed, settings unchanged");
        let edited = fs::read_to_string(tmp.path())?;
        if let Err(error) = parse(&edited) {
            let (_, draft) = tmp.keep()?;
            return Err(error).with_context(|| {
                format!(
                    "invalid edit, settings unchanged. Draft saved at {}",
                    draft.display()
                )
            });
        }
        ensure!(
            read(path)? == prior,
            "the configuration changed while editing"
        );
    }
    if prior.is_some() {
        tmp.persist(path)?;
    } else {
        tmp.persist_noclobber(path)?;
    }
    println!("Saved {}", path.display());
    Ok(())
}

pub fn run(action: Action) -> Result<()> {
    let path = path(&store::own_home()?, false);
    match action {
        Action::Init => write(&path, false),
        Action::Edit => write(&path, true),
        Action::Check | Action::Show => {
            let config = load(&path)?;
            let state = if path.exists() {
                "valid"
            } else {
                "absent, using defaults"
            };
            println!("# {} ({state})", path.display());
            if matches!(action, Action::Show) {
                print!("{}", toml::to_string_pretty(&config)?);
            }
            Ok(())
        }
    }
}
