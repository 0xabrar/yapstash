use regex::Regex;
use serde_json::Value;
use std::{borrow::Cow, sync::LazyLock};
use store::{App, SourceId};

static NOTICE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^(?:Delegated task (?:node:|[^\n]*?\[[\w -]+\]:)|(?:Dynamic workflow|Background command) "[^\n]*?" (?:completed|failed|finished|stopped))"#).unwrap()
});

pub fn blocks(content: &Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        return Some(s.to_owned());
    }
    Some(
        content
            .as_array()?
            .iter()
            .filter_map(|block| {
                if block["type"].as_str().unwrap_or("").contains("image") {
                    Some("[image]")
                } else {
                    block["text"].as_str()
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

pub fn owner(mut body: &str, meta: bool) -> (&'static str, Cow<'_, str>) {
    // Claude Code can put a reminder of its own ahead of what the person typed.
    while let Some((_, rest)) = body
        .trim_start()
        .strip_prefix("<system-reminder>")
        .and_then(|t| t.split_once("</system-reminder>"))
        .filter(|(_, rest)| !meta && !rest.trim().is_empty())
    {
        body = rest.trim_start();
    }
    let text = body.trim_start();
    if meta
        || text
            .contains("Context handoff (full_thread_summary):\nProvider context handoff. Thread:")
        || NOTICE.is_match(text)
    {
        return ("injected", body.into());
    }
    if let Some((cmd, _)) = text
        .strip_prefix("<bash-input>")
        .and_then(|t| t.split_once("</bash-input>"))
    {
        if !cmd.trim().is_empty() {
            return ("human", cmd.trim().into());
        }
    }
    if text.starts_with("<artifact-view-context ") {
        if let Some((_, p)) = text.split_once("</artifact-view-context>") {
            if !p.trim().is_empty() {
                return ("human", p.trim().into());
            }
        }
        return ("injected", body.into());
    }
    if text.starts_with("<command-name>") || text.starts_with("<command-message>") {
        if let Some((args, _)) = text
            .split_once("<command-args>")
            .and_then(|(_, s)| s.split_once("</command-args>"))
        {
            let a = args.trim();
            if !a.is_empty() {
                if injected(a) {
                    return ("injected", a.into());
                }
                let name = text
                    .split_once("<command-name>")
                    .and_then(|(_, s)| s.split_once("</command-name>"))
                    .map_or("", |(name, _)| name);
                return ("human", format!("{name} {a}").trim().to_owned().into());
            }
        }
        return ("injected", body.into());
    }
    (
        if injected(text) { "injected" } else { "human" },
        body.into(),
    )
}
fn injected(s: &str) -> bool {
    INJECTED.iter().any(|p| s.starts_with(p))
}

pub fn message(d: &Value) -> Option<(&'static str, String)> {
    let (body, origin, meta) = match d["type"].as_str()? {
        "assistant" => return Some(("agent", blocks(&d["message"]["content"])?)),
        "user" => (
            blocks(&d["message"]["content"])?,
            &d["origin"],
            d["isMeta"] == true || d["isCompactSummary"] == true,
        ),
        // Typed while the agent was working. Most of these name no origin.
        "attachment" if d["attachment"]["type"] == "queued_command" => {
            let queued = &d["attachment"];
            let other = !matches!(queued["origin"]["kind"].as_str(), None | Some("human"));
            (blocks(&queued["prompt"])?, &queued["origin"], other)
        }
        _ => return None,
    };
    let brief =
        d["isSidechain"] == true && (d["brief"].is_string() || origin["kind"] == "coordinator");
    // Nothing comes before its first message, which can be a skill, or be put in by T3.
    let first = d["isSidechain"] == true && d.get("parentUuid") == Some(&Value::Null);
    let (role, text) = owner(&body, meta && !brief && !first);
    let role = match role {
        "injected" if first && !boilerplate(&text) => "human",
        role => role,
    };
    Some((role, text.into_owned()))
}

/// T3 tells an agent that takes over a thread what was said in it before. This is the thread
/// such a text repeats.
pub fn handed_over(text: &str) -> Option<SourceId> {
    static THREAD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^(?:Context handoff \(full_thread_summary\):\nProvider context handoff\. Thread: (\S+)\. |\[Historical [a-z]+; [a-z_]+; thread=([^;\s]+);)",
        )
        .unwrap()
    });
    let found = THREAD.captures(text.trim_start())?;
    let thread = found.get(1).or(found.get(2))?;
    Some(SourceId::new(App::T3, thread.as_str()))
}

pub fn boilerplate(text: &str) -> bool {
    let text = text.trim_start();
    BOILERPLATE.iter().any(|p| text.starts_with(p))
}
pub fn speaker(kind: &'static str, role: &'static str) -> &'static str {
    if kind != "main" && role == "human" {
        "agent-brief"
    } else {
        role
    }
}
pub fn classify(role: &str, body: String) -> (&'static str, String) {
    match role {
        "assistant" => ("agent", body),
        "user" => {
            let (role, text) = owner(&body, false);
            (role, text.into_owned())
        }
        _ => ("injected", body),
    }
}
const INJECTED: &[&str] = &[
    "<task-notification>",
    "<local-command-stdout>",
    "<local-command-caveat>",
    "[T3 Code:",
    "<agent-message ",
    "<send_user_message_question_reply>",
    "<background-result ",
    "<ci-monitor-event>",
    "Background task completed.",
    "Background command completed (exit ",
    "This agent's report was delivered to ",
    "This agent has not reported yet:",
    "The thread you launched, [",
    "Update on pull request #",
    "The following is the Codex agent history",
    "[Historical user;",
    "[Request interrupted by user",
    "[User attached one or more files without",
    "Continue where you left off. Your last",
    "<system-reminder>",
    "This session is being continued from a previous conversation",
    "# AGENTS.md instructions",
    "<environment_context>",
    "<turn_aborted>",
    "<permissions instructions>",
    "<skill>",
    "<guardian_",
    "<user_instructions>",
];
const BOILERPLATE: &[&str] = &[
    "<system-reminder>",
    "# AGENTS.md instructions",
    "<environment_context>",
    "<permissions instructions>",
    "<skill>",
    "Base directory for this skill: ",
    "<user_instructions>",
    "The following is the Codex agent history",
    "[Image: ",
];
