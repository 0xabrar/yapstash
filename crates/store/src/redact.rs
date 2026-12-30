use anyhow::{anyhow, Context, Result};
use redact_secret::{Action, BuiltInRegistry, DefaultPolicy};
use regex::Regex;
use std::sync::{LazyLock, OnceLock};

pub const GONE: &str = "[redacted]";

/// `redact-secret` leaves short passwords alone. These are the ones that a name points to.
static SHORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?xi)
        (?: --(?:password|passwd|api[_-]?key|access[_-]?token|token|secret)(?:\s+|=)
          | (?:password|passwd|api[_-]?key|access[_-]?token|secret)(?:\\?["'])*\s*[:=]\s* )
        (?: \\?["'] (?<quoted> [^\s"'`\\]+ ) \\?["']
          | (?:\\?["'])* (?<value> [^\s"'`\\,;&)]+ ) )"#,
    )
    .unwrap()
});

fn is_password(value: &str, quoted: bool) -> bool {
    let has = |what: fn(&u8) -> bool| value.as_bytes().iter().any(what);
    let is_code = value.contains(['<', '{', '(', '[', '/', '…'])
        || match quoted {
            true => {
                let signs = ['!', '@', '#', '$', '%', '^', '&', '*'];
                value.starts_with(['$', '%']) || value.contains('.') && !value.contains(signs)
            }
            false => value.contains(['$', '*', '%', '.']),
        };
    value.len() >= 6 && has(u8::is_ascii_digit) && has(u8::is_ascii_alphabetic) && !is_code
}

/// Returns whether there was anything to take out.
pub fn text(value: &mut String) -> Result<bool> {
    static FULL: OnceLock<Option<BuiltInRegistry>> = OnceLock::new();
    let detector = FULL
        .get_or_init(|| BuiltInRegistry::with_built_in().ok())
        .as_ref()
        .context("cannot look for secrets")?;
    let findings = detector
        .scan(value, &DefaultPolicy)
        .map_err(|_| anyhow!("cannot look for secrets"))?;
    let mut changed = false;
    for finding in findings.into_iter().rev() {
        if matches!(finding.action(), Action::Redact | Action::Block) {
            let range = finding.range();
            value.replace_range(range.start()..range.end(), GONE);
            changed = true;
        }
    }
    let short = SHORT.captures_iter(value).filter_map(|c| {
        let (start, password, quoted) = match (c.name("quoted"), c.name("value")) {
            (Some(m), _) => (m.start(), m.as_str(), true),
            (_, m) => (m?.start(), m?.as_str().trim_end_matches('.'), false),
        };
        is_password(password, quoted).then(|| start..start + password.len())
    });
    let short: Vec<_> = short.collect();
    for range in short.into_iter().rev() {
        value.replace_range(range, GONE);
        changed = true;
    }
    Ok(changed)
}

pub fn is_secret(name: &str, value: &str) -> Result<bool> {
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("(?i)pass|pwd|secret|token|key|auth|credential").unwrap());
    if value.len() > 4096 || !NAME.is_match(name) {
        return Ok(false);
    }
    text(&mut serde_json::json!({ name: value }).to_string())
}

pub fn checkpoint(cursor: &mut String) -> Result<bool> {
    use serde_json::Value;
    fn visit(value: &mut Value) -> Result<bool> {
        let mut changed = false;
        match value {
            Value::String(s) => return text(s),
            Value::Array(items) => {
                for item in items {
                    changed |= visit(item)?;
                }
            }
            Value::Object(map) => {
                for (name, item) in map {
                    if matches!(
                        name.as_str(),
                        "id" | "reference"
                            | "script"
                            | "started_by"
                            | "split_from"
                            | "copied"
                            | "turns"
                            | "used"
                            | "check"
                    ) {
                        continue;
                    }
                    changed |= visit(item)?;
                }
            }
            _ => {}
        }
        Ok(changed)
    }
    let Ok(mut json) = serde_json::from_str::<Value>(cursor) else {
        return text(cursor);
    };
    let changed = visit(&mut json)?;
    if changed {
        *cursor = serde_json::to_string(&json)?;
    }
    Ok(changed)
}

pub fn entry(entry: &mut crate::Entry) -> Result<bool> {
    let mut changed = text(&mut entry.text)?;
    if let Some(to) = &mut entry.to {
        if to.parse::<crate::SourceId>().is_err() {
            changed |= text(to)?;
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_and_only_destructive_for_strong_findings() -> Result<()> {
        let key = format!("ghp_{}", "aB3dE6".repeat(6));
        let mut message = format!("é {key} {key}");
        text(&mut message)?;
        assert!(message == "é [redacted] [redacted]");
        text(&mut message)?;
        assert!(message == "é [redacted] [redacted]");
        let mut warning = format!("twilio here is {}", "a1bcde23".repeat(4));
        let registry = BuiltInRegistry::with_built_in().unwrap();
        assert!(registry
            .scan(&warning, &DefaultPolicy)
            .unwrap()
            .iter()
            .any(|f| f.action() == Action::Warn));
        assert!(!text(&mut warning)?);
        Ok(())
    }

    #[test]
    fn a_short_password_goes_when_its_name_is_there_but_words_and_code_stay() -> Result<()> {
        for (before, after) in [
            (
                "draw --password hunter2 -u me",
                "draw --password [redacted] -u me",
            ),
            (
                "mysql --password='c0rrect-horse-9!'",
                "mysql --password='[redacted]'",
            ),
            (
                "Use api_key=abcdef123 for it",
                "Use api_key=[redacted] for it",
            ),
            ("The password: hunter2.", "The password: [redacted]."),
            (
                "sudo --password='Xk9$mP2*q' ls",
                "sudo --password='[redacted]' ls",
            ),
            (r#"password="p@ss.w0rd!;x""#, r#"password="[redacted]""#),
            (
                r#"{\"password\": \"hunter2\"}"#,
                r#"{\"password\": \"[redacted]\"}"#,
            ),
        ] {
            let mut saved = before.to_owned();
            assert!(text(&mut saved)?, "{before}");
            assert_eq!(saved, after);
            assert!(!text(&mut saved)?, "{after}");
        }
        for same in [
            "Password: ask me later. The secret: 2 eggs",
            "interface A { password: string; apiKey: string2[] }",
            "login --password \"$PASS1\" --token $(cat token1) --secret <your-secret-1>",
            "const apiKey = process.env.KEY1; const secret = load1(name)",
            "--token-file /run/secrets/a1 --secret projects/app1/secret",
            r#"{ password: "form.st2", secret: "app1/key" }"#,
            r#"apiKey="$KEY1" password="%PASS1%" secret="${{secrets.KEY1}}""#,
        ] {
            assert!(!text(&mut same.to_owned())?, "{same}");
        }
        Ok(())
    }
}
