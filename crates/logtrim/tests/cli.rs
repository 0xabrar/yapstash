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
        vec!["sync", "--only", "claude:a"],
        vec!["sync", "--delete", "providers", "--stays"],
        vec!["sync", "--delete"],
        vec!["sync", "--delete", "t3"],
        vec![
            "sync",
            "--delete",
            "providers",
            "--delete",
            "providers-and-t3",
        ],
        vec!["sync", "--retention-seconds", "2"],
        vec!["sync", "--guardian-review-seconds", "3"],
        vec!["sync", "--report", "--retention-days", "1"],
        vec!["sync", "--report", "--guardian-review-days", "1"],
        vec!["sync", "--report", "--guardian-review-seconds", "0"],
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

fn sync(home: &Path, db: &Path, more: &[&str]) -> (bool, String) {
    let out = logtrim(home)
        .arg("sync")
        .arg("--home")
        .arg(home)
        .arg("--db")
        .arg(db)
        .args(more)
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8(text).unwrap())
}

#[test]
fn standalone_archived_claude_is_checked_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (home, db) = (dir.path().join("home"), dir.path().join("chats.db"));
    let project = home.join(".claude/projects/-code");
    std::fs::create_dir_all(&project).unwrap();
    let log = project.join("a.jsonl");
    let line = r#"{"type":"user","timestamp":"2026-12-01T10:00:00Z","message":{"content":"Hi"}}"#;
    std::fs::write(&log, format!("{line}\n")).unwrap();
    let record = home.join(".config/Claude/claude-code-sessions/x/y/local_a.json");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    let archived = r#"{"cliSessionId":"a","isArchived":true,"archiveSetAtMs":1796122800000}"#;
    std::fs::write(&record, archived).unwrap();
    let due = ["--now", "2026-12-31T11:00:00Z"];

    assert!(!sync(&home, &db, &["--report"]).0 && !db.exists());
    let (ok, text) = save(&home, &db);
    assert!(
        ok && !text.contains("deleted,") && !text.contains("OpenCode"),
        "{text}"
    );
    assert!(log.exists() && record.exists());
    let (ok, text) = sync(
        &home,
        &db,
        &[&due[..], &["--report", "--delete", "providers-and-t3"]].concat(),
    );
    assert!(
        ok && text.contains("0 chats would be deleted") && text.contains("outside T3 Code"),
        "{text}"
    );
    assert!(log.exists() && record.exists());

    let (ok, text) = sync(
        &home,
        &db,
        &[
            "--delete",
            "providers-and-t3",
            "--now",
            "2026-12-31T10:59:59Z",
        ],
    );
    assert!(
        ok && text.contains("0 chats were deleted") && log.exists(),
        "{text}"
    );
    assert!(
        !sync(
            &home,
            &db,
            &["--delete", "providers-and-t3", "--now", "soon"]
        )
        .0 && log.exists()
    );
    let (ok, text) = sync(
        &home,
        &db,
        &[&due[..], &["--delete", "providers-and-t3"]].concat(),
    );
    assert!(ok && text.contains("0 chats were deleted"), "{text}");
    assert!(!text.contains("OpenCode"), "{text}");
    assert!(log.exists() && record.exists());
}

#[test]
fn opencode_only_gets_smaller_with_delete() {
    let dir = tempfile::tempdir().unwrap();
    let (home, saved) = (dir.path(), dir.path().join("chats.db"));
    let folder = home.join(".local/share/opencode");
    let snapshot = folder.join("snapshot/gone");
    std::fs::create_dir_all(&snapshot).unwrap();
    let db = rusqlite::Connection::open(folder.join("opencode.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE session_v2 (id TEXT, project_id TEXT);
         CREATE TABLE session (id TEXT, project_id TEXT);",
    )
    .unwrap();
    drop(db);

    assert!(save(home, &saved).0 && snapshot.exists());
    let (ok, text) = sync(home, &saved, &["--report"]);
    assert!(
        ok && text.contains("1 projects") && text.contains("would be removed"),
        "{text}"
    );
    assert!(snapshot.exists());
    let only = ["--delete", "providers", "--only", "opencode:ses_1"];
    assert!(sync(home, &saved, &only).0 && snapshot.exists());
    let few = ["--delete", "providers", "--at-most", "1"];
    assert!(sync(home, &saved, &few).0 && snapshot.exists());

    let config = home.join(".config/yapstash/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    for settings in [
        "[maintenance]\ncompact_opencode = false",
        "[sources]\nopencode = false",
        "[sources]\nexclude_projects = ['Private']",
    ] {
        std::fs::write(&config, settings).unwrap();
        let (ok, text) = sync(home, &saved, &["--report"]);
        assert!(ok && !text.contains("would be removed"), "{text}");
        assert!(sync(home, &saved, &["--delete", "providers"]).0 && snapshot.exists());
    }
    std::fs::write(&config, "").unwrap();
    let (ok, text) = sync(home, &saved, &["--delete", "providers"]);
    let busy = text.contains("were left alone, because it is running");
    assert!(ok && (busy || text.contains("were removed")), "{text}");
    assert_eq!(snapshot.exists(), busy);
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
            && text.contains("retention_seconds = 2592000")
            && text.contains("guardian_review_seconds = 86400")
    );
    assert!(config("check", "").status.success() && !file.exists());
    assert!(config("init", "").status.success() && file.exists());
    let editor = "sed -i 's/retention_seconds = 2592000/retention_seconds = 1800/'";
    assert!(config("edit", editor).status.success());
    let edited = std::fs::read_to_string(&file).unwrap();
    assert!(edited.contains("retention_seconds = 1800"));
    assert!(!config("init", "").status.success());
    assert!(!config("edit", "sed -i 's/retention_seconds/typo/'")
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
fn invalid_settings_stop_before_opening_the_archive_and_copies_are_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let xdg = home.join("custom");
    std::fs::create_dir_all(xdg.join("yapstash")).unwrap();
    for bad in [
        "[cleanup]\nretention_seconds = 0",
        "[cleanup]\nretention_seconds = 0.5",
        "[cleanup]\nguardian_review_days = 1",
        "[cleanup]\nguardian_review_seconds = -1",
        "[sources]\nexclude_projects = [' ']",
        "[cleanup]\nretention_days = 1",
        "[maintenance]\narchive_finished_chats = 'no'",
        "[bad]",
        "delete = true",
        "###\n[",
    ] {
        std::fs::write(xdg.join("yapstash/config.toml"), bad).unwrap();
        for args in [&["config", "check"][..], &["sync", "--delete", "providers"]] {
            let out = logtrim(home)
                .env("XDG_CONFIG_HOME", &xdg)
                .args(args)
                .output()
                .unwrap();
            assert!(
                !out.status.success()
                    && String::from_utf8_lossy(&out.stderr).contains("config.toml"),
                "{bad}: {out:?}"
            );
        }
    }
    assert!(!home.join(".local/share/chats").exists());
    let explicit_home = |user: &Path| {
        logtrim(user)
            .env("XDG_CONFIG_HOME", &xdg)
            .args(["sync", "--home"])
            .arg(home)
            .arg("--db")
            .arg(home.join("copy.db"))
            .output()
            .unwrap()
    };
    assert!(!explicit_home(home).status.success());
    let other = tempfile::tempdir().unwrap();
    let out = explicit_home(other.path());
    assert!(out.status.success(), "{out:?}");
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
