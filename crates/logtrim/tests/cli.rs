use std::{path::Path, process::Command};

fn logtrim(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_logtrim"));
    cmd.env("HOME", home).env_remove("XDG_CONFIG_HOME");
    cmd
}

fn save(home: &Path, db: &Path) -> (bool, String) {
    let out = logtrim(home)
        .arg("sync")
        .arg("--home")
        .arg(home)
        .arg("--db")
        .arg(db)
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8(text).unwrap())
}

#[test]
fn only_one_logtrim_runs_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("data/chats.db");
    let (ok, text) = save(dir.path(), &db);
    assert!(ok, "{text}");
    let held = store::Writer::open(&db).unwrap();
    let (ok, text) = save(dir.path(), &db);
    assert!(!ok && text.contains("already writing"), "{text}");
    drop(held);
    assert!(save(dir.path(), &db).0);
}

#[test]
fn without_paths_it_is_the_persons_own_home() {
    let home = tempfile::tempdir().unwrap();
    let out = logtrim(home.path()).arg("sync").output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(home.path().join(".local/share/chats/chats.db").is_file());
}

#[test]
fn both_paths_have_to_be_given() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("chats.db");
    assert!(!save(&dir.path().join("missing"), &db).0);
    assert!(!db.exists());
    for args in [
        vec!["sync", "--home", dir.path().to_str().unwrap()],
        vec!["sync", "--db", "x"],
    ] {
        let out = logtrim(dir.path())
            .args(&args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(!dir.path().join(".local/share/chats").exists());
    }
}

#[test]
fn config_uses_xdg_without_touching_the_archive_and_validates_edits() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let xdg = home.join("custom config");
    let file = xdg.join("yapstash/config.toml");
    let config = |action: &str, editor: &str| {
        logtrim(home)
            .env("XDG_CONFIG_HOME", &xdg)
            .env("VISUAL", editor)
            .args(["config", action])
            .output()
            .unwrap()
    };
    let output = config("show", "");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success()
            && text.contains("retention_days = 7")
            && text.contains("guardian_review_days = 1")
    );
    assert!(config("check", "").status.success() && !file.exists());
    assert!(config("init", "").status.success() && file.exists());
    assert!(
        config("edit", "sed -i 's/retention_days = 7/retention_days = 2/'")
            .status
            .success()
    );
    let edited = std::fs::read_to_string(&file).unwrap();
    assert!(edited.contains("retention_days = 2"));
    assert!(!config("init", "").status.success());
    assert!(!config("edit", "sed -i 's/retention_days/typo/'")
        .status
        .success());
    assert!(!config("edit", "false").status.success());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), edited);
    assert!(!home.join(".local/share/chats").exists());

    let out = logtrim(home)
        .env("XDG_CONFIG_HOME", "relative")
        .current_dir(home)
        .args(["config", "init"])
        .output()
        .unwrap();
    assert!(out.status.success() && home.join(".config/yapstash/config.toml").exists());
    assert!(!home.join("relative").exists());
}

#[test]
fn the_word_index_is_in_the_archive_and_rebuild_needs_no_originals() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let db = home.join("chats.db");
    let rebuild = || {
        logtrim(home)
            .args(["rebuild-index", "--home"])
            .arg(home)
            .arg("--db")
            .arg(&db)
            .output()
            .unwrap()
    };
    assert!(!rebuild().status.success());
    assert!(!db.exists());
    assert!(save(home, &db).0);
    for _ in 0..2 {
        let out = rebuild();
        assert!(out.status.success(), "{out:?}");
    }
    assert!(!home.join("chats.db.words").exists());
    assert!(!home.join("chats.db.words.sum").exists());
    let db = store::Reader::open(&db).unwrap();
    assert!(db.find(&["harbour".into()]).unwrap().chats().is_empty());
}
