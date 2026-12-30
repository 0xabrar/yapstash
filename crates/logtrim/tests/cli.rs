use std::{path::Path, process::Command};

fn logtrim(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_logtrim"));
    cmd.env("HOME", home).env_remove("XDG_CONFIG_HOME");
    cmd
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
