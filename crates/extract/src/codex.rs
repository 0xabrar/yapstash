//! Codex's logs, `rollout-DATE-ID.jsonl`. They start out in `.codex/sessions/`, move to
//! `.codex/archived_sessions/` when the chat is archived, and are compressed to `.jsonl.zst`
//! when they are old.

use crate::{
    database::Database,
    logs::{self, Line, State, Used},
    record, tools,
    unknown::{has_any_text, looks_like_prose, Unknown},
    About, Found, LogMetadata, Originals, ParentCheck, Reading,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    cell::{OnceCell, RefCell},
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
};
use store::{App, ChatKind, EntryKind, SourceId, Who};

#[path = "codex_history.rs"]
mod history;

const FOLDERS: [&str; 2] = ["sessions", "archived_sessions"];

pub fn open(home: &Path) -> Result<Option<Box<dyn Originals>>> {
    let folder = home.join(".codex");
    for logs in FOLDERS {
        if folder.join(logs).try_exists()? {
            return Ok(Some(Box::new(Codex {
                folder,
                names: OnceCell::new(),
                reviews: RefCell::default(),
            })));
        }
    }
    Ok(None)
}

struct Codex {
    folder: PathBuf,
    names: OnceCell<HashMap<String, String>>,
    reviews: RefCell<HashMap<String, bool>>,
}

/// The chats in which Codex lets a model decide whether a command may run. Nobody started them or
/// reads them, so they aren't listed with the others.
pub fn guardian_reviews(home: &Path) -> Result<Vec<Found>> {
    let mut logs = logs(&home.join(".codex"), &mut vec![])?;
    logs.retain(|_, log| is_review(log));
    Ok(logs::found(App::Codex, logs))
}

fn logs(folder: &Path, copies: &mut Vec<(String, PathBuf)>) -> Result<BTreeMap<String, PathBuf>> {
    let mut logs = BTreeMap::new();
    for logs_in in FOLDERS {
        logs::find(&folder.join(logs_in), &id, &mut logs, copies)?;
    }
    Ok(logs)
}

pub fn codex_header(log: &Path) -> Result<Option<Value>> {
    let first = logs::first_line(log)?;
    Ok(serde_json::from_slice::<Value>(&first)
        .ok()
        .filter(|header| header["type"] == "session_meta" && header["payload"].is_object()))
}

fn is_review(log: &Path) -> bool {
    let first = logs::first_line(log).unwrap_or_default();
    memchr::memmem::find(&first, b"\"guardian\"").is_some()
        && serde_json::from_slice::<Value>(&first)
            .is_ok_and(|r| r["payload"]["source"]["subagent"]["other"] == "guardian")
}

pub(super) fn matches_boundary(checkpoint: &Value, ordinal: u64, bytes: u64) -> bool {
    checkpoint["open"] == false
        && checkpoint["state"]["next_ordinal"] == ordinal
        && checkpoint["byte"] == bytes
}

impl Originals for Codex {
    fn store(&self) -> App {
        App::Codex
    }

    fn list(&self) -> Result<Vec<Found>> {
        Ok(self.list_with_copies()?.0)
    }

    fn list_with_copies(&self) -> Result<(Vec<Found>, Vec<Found>)> {
        let mut copies = vec![];
        let mut logs = logs(&self.folder, &mut copies)?;
        let mut reviews = self.reviews.borrow_mut();
        logs.retain(|id, log| !*reviews.entry(id.clone()).or_insert_with(|| is_review(log)));
        copies.retain(|(id, _)| logs.contains_key(id));
        Ok((
            logs::found(App::Codex, logs),
            logs::found(App::Codex, copies),
        ))
    }

    fn log_metadata(&self, original: &Found) -> Result<LogMetadata> {
        let header = codex_header(Path::new(&original.location))?
            .with_context(|| format!("{} has an invalid Codex session header", original.id))?;
        let meta = &header["payload"];
        let source = |id: &Value| id.as_str().map(|s| SourceId::new(App::Codex, s));
        let parent = source(&meta["parent_thread_id"])
            .or_else(|| source(&meta["source"]["subagent"]["thread_spawn"]["parent_thread_id"]));
        let kind = if parent.is_some() || is_subagent(meta) {
            ChatKind::Subagent
        } else {
            ChatKind::Main
        };
        Ok(LogMetadata {
            kind,
            started_by: parent,
            project: meta["cwd"].as_str().map(str::to_owned),
            split_from: source(&meta["forked_from_id"]),
        })
    }

    fn read(&self, original: &Found, read_up_to: Option<&str>) -> Result<Reading> {
        self.read_with_parent_check(original, read_up_to, &|_, _, _| Ok(None))
    }

    fn read_with_parent_check(
        &self,
        original: &Found,
        read_up_to: Option<&str>,
        parent_saved: &ParentCheck<'_>,
    ) -> Result<Reading> {
        let path = Path::new(&original.location);
        let mut news = history::read(&self.folder, &original.id, path, read_up_to, parent_saved)?;
        let names = self.names.get_or_init(|| readable_titles(&self.folder));
        let chat = news.state();
        chat.next_ordinal = chat.replay.boundary(chat.next_ordinal);
        // Remembered, because Codex can forget about a chat before its log is gone.
        if let Some(name) = names.get(&original.id.id) {
            chat.name = Some(name.clone());
        }
        let about = About {
            git: Default::default(),
            kind: match chat.subagent {
                true => ChatKind::Subagent,
                false => ChatKind::Main,
            },
            title: chat.name.clone().or_else(|| chat.title.clone()),
            project: chat.project.clone(),
            provider: Some("codex".into()),
            model: chat.model.clone(),
            started_by: (chat.started_by.as_ref()).map(|id| SourceId::new(App::Codex, id)),
            same_chat: vec![],
            finished: None,
            tokens: chat.used.tokens(),
        };
        let split_from = chat.split_from.clone();
        Ok(Reading {
            lines: Some(news.lines()),
            read_up_to: news.read_up_to()?,
            superseded: news.superseded,
            entries: news.entries,
            unknown: news.unknown,
            whole: news.whole,
            active: news.active.into_iter().map(|(_, time)| time).collect(),
            ran: vec![],
            places: news.places,
            split_from: split_from.map(|id| SourceId::new(App::Codex, id)),
            about,
        })
    }

    fn is_gone(&self, original: &Found) -> Result<bool> {
        let path = Path::new(&original.location);
        match path.parent() {
            Some(folder) if folder.starts_with(&self.folder) => logs::is_gone(folder, path),
            _ => Ok(false),
        }
    }
}

fn id(_: &Path, stem: &str) -> Option<String> {
    let name = stem.strip_prefix("rollout-")?;
    Some(name.get(name.len().checked_sub(36)?..)?.to_owned())
}

fn readable_titles(folder: &Path) -> HashMap<String, String> {
    let mut names = HashMap::new();
    let list = fs::read_to_string(folder.join("session_index.jsonl")).unwrap_or_default();
    for line in list.lines() {
        let line: Value = serde_json::from_str(line).unwrap_or_default();
        if let (Some(id), Some(name)) = (line["id"].as_str(), line["thread_name"].as_str()) {
            names.insert(id.to_owned(), name.to_owned());
        }
    }
    names.extend(database_names(folder).unwrap_or_default());
    names.retain(|_, name| !name.trim().is_empty());
    names
}

fn catalog(folder: &Path) -> Result<Option<Database>> {
    // The number goes up when Codex changes the layout, and the old file stays behind.
    let version = |path: &Path| -> Option<u32> {
        let name = path.file_name()?.to_str()?;
        let version = name.strip_prefix("state_")?.strip_suffix(".sqlite")?;
        version.parse().ok()
    };
    if !folder.try_exists()? {
        return Ok(None);
    }
    let files = fs::read_dir(folder)?.filter_map(|f| Some(f.ok()?.path()));
    let Some((_, path)) = files.filter_map(|p| Some((version(&p)?, p))).max() else {
        return Ok(None);
    };
    Database::at(path)
}

pub fn codex_revision(path: &Path) -> Option<(&str, &str)> {
    let stem = logs::stem(path.file_name()?.to_str()?)?.strip_prefix("rollout-")?;
    let (prefix, revision) = stem.rsplit_once('_')?;
    let root = prefix.get(prefix.len().checked_sub(36)?..)?;
    (revision.len() == 36).then_some((root, revision))
}

pub fn current_rollouts(home: &Path) -> Result<HashMap<SourceId, SourceId>> {
    let Some(db) = catalog(&home.join(".codex"))? else {
        return Ok(HashMap::new());
    };
    db.read(|db| {
        let mut result = HashMap::new();
        let mut query =
            db.prepare("SELECT id,rollout_path FROM threads WHERE rollout_path IS NOT NULL")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let root: String = row.get(0)?;
            let path: String = row.get(1)?;
            let Some(stem) = Path::new(&path)
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(logs::stem)
            else {
                continue;
            };
            let active = match codex_revision(Path::new(&path)) {
                Some((thread, rollout)) if thread == root => rollout,
                None if stem
                    .strip_prefix("rollout-")
                    .is_some_and(|s| s.ends_with(&format!("-{root}"))) =>
                {
                    root.as_str()
                }
                _ => continue,
            };
            result.insert(
                SourceId::new(App::Codex, &root),
                SourceId::new(App::Codex, active),
            );
        }
        Ok(result)
    })
}

fn database_names(folder: &Path) -> Result<Vec<(String, String)>> {
    let Some(db) = catalog(folder)? else {
        return Ok(vec![]);
    };
    db.read(|db| {
        let mut named = db.prepare("SELECT id, name FROM threads WHERE name IS NOT NULL")?;
        let names = named.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(names.collect::<rusqlite::Result<_>>()?)
    })
}

const LEFT_OUT: &[&str] = &[
    "compacted",
    "dynamic_tools_updated",
    "inter_agent_communication_metadata",
    "retained_context",
    "security_risk_score",
    "session_meta",
    "token_usage_record",
    "turn_context",
    "world_state",
];
const RESPONSES_LEFT_OUT: &[&str] = &[
    "additional_tools",
    "compaction",
    "compaction_summary",
    "compaction_trigger",
    "configuration_update",
    "context_compaction",
    "custom_tool_call_output",
    "function_call_output",
    "ghost_snapshot",
    "reasoning",
    "tool_search_output",
];
/// The messages among these repeat a response.
const EVENTS_LEFT_OUT: &[&str] = &[
    "agent_message",
    "agent_reasoning",
    "agent_reasoning_raw_content",
    "agent_reasoning_section_break",
    "apply_patch_approval_request",
    "collab_agent_interaction_begin",
    "collab_agent_interaction_end",
    "collab_agent_spawn_begin",
    "collab_agent_spawn_end",
    "collab_close_begin",
    "collab_close_end",
    "collab_resume_begin",
    "collab_resume_end",
    "collab_waiting_begin",
    "collab_waiting_end",
    "context_compacted",
    "deprecation_notice",
    "dynamic_tool_call_request",
    "dynamic_tool_call_response",
    "entered_review_mode",
    "error",
    "exec_approval_request",
    "exec_command_begin",
    "exec_command_end",
    "exited_review_mode",
    "guardian_assessment",
    "guardian_warning",
    "hook_completed",
    "hook_started",
    "image_generation_begin",
    "image_generation_end",
    "mcp_tool_call_begin",
    "mcp_tool_call_end",
    "patch_apply_begin",
    "patch_apply_end",
    "patch_apply_updated",
    "plan_update",
    "raw_response_completed",
    "stream_error",
    "sub_agent_activity",
    "task_complete",
    "task_started",
    "terminal_interaction",
    "thread_goal_updated",
    "thread_name_updated",
    "thread_rolled_back",
    "thread_settings_applied",
    "token_count",
    "turn_aborted",
    "turn_complete",
    "turn_diff",
    "turn_started",
    "undo_completed",
    "user_message",
    "view_image_tool_call",
    "warning",
    "web_search_begin",
    "web_search_end",
];
const ITEMS_LEFT_OUT: &[&str] = &[
    "AgentMessage",
    "CollabAgentToolCall",
    "CommandExecution",
    "ContextCompaction",
    "DynamicToolCall",
    "EnteredReviewMode",
    "ExitedReviewMode",
    "Extension",
    "FileChange",
    "FunctionCallOutput",
    "HookPrompt",
    "ImageGeneration",
    "ImageView",
    "McpToolCall",
    "Plan",
    "Reasoning",
    "SubAgentActivity",
    "UserMessage",
    "WebSearch",
];
const PARTS_LEFT_OUT: &[&str] = &["input_image", "input_audio"];

fn check(record: &Value, unknown: &mut Unknown) {
    let (kind, data) = (&record["type"], &record["payload"]);
    let (of_data, item) = (&data["type"], &data["item"]);
    match (kind.as_str(), of_data.as_str()) {
        (Some("response_item"), Some("message")) => match data["role"].as_str() {
            Some("developer" | "system") => {}
            Some("user" | "assistant") => {
                unknown.check_content(&[kind, of_data], &data["content"], PARTS_LEFT_OUT)
            }
            _ if has_any_text(&data["content"]) || looks_like_prose(data) => {
                unknown.add(&[kind, of_data])
            }
            _ => {}
        },
        (Some("response_item"), Some("agent_message")) if is_encrypted(data) => {}
        (Some("response_item"), Some("agent_message")) => {
            unknown.check_content(&[kind, of_data], &data["content"], PARTS_LEFT_OUT);
        }
        (Some("response_item"), Some(kind))
            if RESPONSES_LEFT_OUT.contains(&kind) || kind.ends_with("_call") => {}
        (Some("event_msg"), Some("item_completed")) => {
            let is_left_out = (item["type"].as_str()).is_some_and(|i| ITEMS_LEFT_OUT.contains(&i));
            if !is_left_out && looks_like_prose(data) {
                unknown.add(&[kind, of_data, &item["type"]]);
            }
        }
        (Some("event_msg"), Some(event)) if EVENTS_LEFT_OUT.contains(&event) => {}
        (Some(kind), _) if LEFT_OUT.contains(&kind) => {}
        _ if looks_like_prose(record)
            || has_any_text(&data["content"])
            || has_any_text(&data["text"]) =>
        {
            unknown.add(&[kind, of_data]);
        }
        _ => {}
    }
}

/// Codex encrypts what agents tell each other, except for their final reports.
/// The readable part of an encrypted message is a header that Codex wrote.
fn is_encrypted(message: &Value) -> bool {
    let mut parts = message["content"].as_array().into_iter().flatten();
    parts.any(|p| p["type"] == "encrypted_content")
}

#[derive(Serialize, Deserialize, Default)]
struct Chat {
    has_base: bool,
    #[serde(skip)]
    replay: history::Replay,
    next_ordinal: Option<u64>,
    name: Option<String>,
    title: Option<String>,
    subagent: bool,
    started_by: Option<String>,
    project: Option<String>,
    model: Option<String>,
    copied: Option<(String, u64)>,
    split_from: Option<String>,
    used: Used,
    counted: bool,
    asked: Vec<String>,
    dialogs: BTreeMap<String, Value>,
}

impl State for Chat {
    const VERSION: u32 = 10;

    fn check_line(&mut self, raw: &[u8], loss: Option<logs::Loss<'_>>) -> Result<()> {
        if self.replay.replaying() {
            return self.replay.check_line(raw, loss);
        }
        if self.next_ordinal.is_some() && self.replay.check_line(raw, loss).is_err() {
            self.next_ordinal = None;
        }
        Ok(())
    }

    fn record(&mut self, record: &Value, line: &mut Line) -> Result<()> {
        check(record, line.unknown);
        let data = &record["payload"];
        let ordinal = record["ordinal"].as_u64();
        if line.number == 1 && record["type"] == "session_meta" && data["id"] == line.source.id {
            self.next_ordinal = Some(0);
        }
        self.next_ordinal = self
            .next_ordinal
            .filter(|n| Some(*n) == ordinal)
            .and_then(|n| n.checked_add(1));
        if !self.replay.visible(record, line.number)
            && !matches!(
                record["type"].as_str(),
                Some("session_meta" | "token_usage_record")
            )
            && data["type"] != "token_count"
        {
            return Ok(());
        }
        line.copied_from = match (&self.copied, record["ordinal"].as_u64()) {
            (Some((from, below)), Some(n)) if n < *below => {
                Some(SourceId::new(App::Codex, from.as_str()))
            }
            _ => None,
        };
        // A copied record keeps its ID.
        line.id = [&data["id"], &data["item"]["id"], &data["call_id"]]
            .into_iter()
            .find_map(|id| id.as_str().map(str::to_owned));
        line.copy_of = line.copied_from.clone().zip(line.id.clone());
        let own = line.copied_from.is_none();
        match (record["type"].as_str(), data["type"].as_str()) {
            (Some("session_meta"), _) => self.about(data, line),
            (Some("turn_context"), _) if own => {
                if let Some(model) = data["model"].as_str() {
                    self.model = Some(model.to_owned());
                }
            }
            (Some("token_usage_record"), _) if data["thread_id"] == line.source.id.as_str() => {
                let now = used(&data["usage"]);
                if !self.counted {
                    self.counted = true;
                    self.used = Used::default();
                    // A chat can be older than these records. The first one knows the total.
                    let total = &data["thread_token_usage"];
                    if total.is_object() {
                        let total = used(total);
                        self.used
                            .add("before", std::array::from_fn(|i| total[i] - now[i]));
                    }
                }
                let request = data["response_id"].as_str().unwrap_or_default();
                self.used.add(request, now);
            }
            (Some("event_msg"), Some("token_count")) if own && !self.counted => {
                let total = &data["info"]["total_token_usage"];
                if total.is_object() {
                    self.used.add("total", used(total));
                }
            }
            (Some("event_msg"), Some("item_completed")) => Self::ran(&data["item"], line),
            (Some("response_item"), Some("message")) => self.message(data, line)?,
            (Some("response_item"), Some("agent_message")) => {
                if !is_encrypted(data) {
                    let text = record::blocks(&data["content"]).unwrap_or_default();
                    line.message(Who::Injected, EntryKind::Message, text);
                }
            }
            (Some("response_item"), Some("function_call_output")) => self.answer(data, line),
            (Some("response_item"), Some(kind)) => {
                if let Some(tool) = kind.strip_suffix("_call") {
                    self.call(tool, data, line)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn used(usage: &Value) -> [i64; 3] {
    let count = |key: &str| usage[key].as_i64().unwrap_or(0);
    let cached = count("cached_input_tokens");
    [
        cached,
        count("input_tokens") - cached,
        count("output_tokens"),
    ]
}

fn is_subagent(meta: &Value) -> bool {
    meta["thread_source"].as_str().is_some_and(|s| s != "user")
        || !meta["source"]["subagent"].is_null()
}

impl Chat {
    fn about(&mut self, meta: &Value, line: &Line) {
        // A chat that was split off also holds a copy of the other one's.
        if line.number != 1 && !self.replay.own_header && meta["id"] != line.source.id.as_str() {
            return;
        }
        if !meta["history_base"].is_null() {
            self.has_base = true;
        }
        let text = |v: &Value| v.as_str().map(str::to_owned);
        self.title = text(&meta["title"]).or_else(|| text(&meta["agent_path"]));
        self.project = text(&meta["cwd"]);
        self.subagent = is_subagent(meta);
        let spawn = &meta["source"]["subagent"]["thread_spawn"];
        self.started_by =
            text(&meta["parent_thread_id"]).or_else(|| text(&spawn["parent_thread_id"]));
        self.split_from = text(&meta["forked_from_id"]);
        self.copied =
            text(&meta["forked_from_id"]).zip(meta["subagent_history_start_ordinal"].as_u64());
    }

    fn message(&mut self, message: &Value, line: &mut Line) -> Result<()> {
        let role = message["role"].as_str().unwrap_or_default();
        // The others are Codex's own instructions.
        if !matches!(role, "user" | "assistant") {
            return Ok(());
        }
        let body = record::blocks(&message["content"]).unwrap_or_default();
        if let Some(answers) = tools::late_answers(&body).filter(|_| role == "user") {
            line.message(Who::Human, EntryKind::Answer, answers);
            return Ok(());
        }
        let (who, body) = match record::classify(role, body) {
            ("agent", body) => (Who::Agent, body),
            ("human", body) if self.subagent => (Who::AgentBrief, body),
            ("human", body) => (Who::Human, body),
            (_, body) if record::boilerplate(&body) => return Ok(()),
            (_, body) => (Who::Injected, body),
        };
        let mut kind = EntryKind::Message;
        if who == Who::Human && !self.asked.is_empty() {
            let mut body = body.clone();
            store::redact::text(&mut body)?;
            let answers = |q: &String| body.strip_prefix(q.as_str())?.strip_prefix('\n');
            if let Some(n) = self.asked.iter().position(|q| answers(q).is_some()) {
                self.asked.remove(n);
                kind = EntryKind::Answer;
            }
        }
        let to = (who == Who::AgentBrief).then(|| line.source.to_string());
        if let Some(entry) = line.message(who, kind, body) {
            entry.to = to;
        }
        Ok(())
    }

    fn call(&mut self, kind: &str, call: &Value, line: &mut Line) -> Result<()> {
        let name = call["name"].as_str().unwrap_or(kind);
        let mut input = [&call["arguments"], &call["input"], &call["action"]]
            .into_iter()
            .find(|v| !v.is_null())
            .cloned()
            .unwrap_or_default();
        if let Some(arguments) = call["arguments"].as_str() {
            input = serde_json::from_str(arguments).unwrap_or(input);
        }
        let words = |key: &str| input[key].as_str().unwrap_or_default().to_owned();
        let (kind, text) = match name {
            "request_user_input" | "request_user_input_async" => {
                let questions = questions(&input["questions"]);
                let text = tools::questions(&questions);
                if name == "request_user_input" {
                    let id = call["call_id"].as_str().unwrap_or_default();
                    self.dialogs.insert(id.to_owned(), questions);
                } else {
                    let asked = questions.as_array().into_iter().flatten();
                    for question in asked.filter_map(|q| q["question"].as_str()) {
                        let mut question = question.to_owned();
                        store::redact::text(&mut question)?;
                        self.asked.push(question);
                    }
                }
                (EntryKind::Question, text)
            }
            "send_to_user" | "send_message_to_user_async" => (EntryKind::Shown, words("message")),
            _ => {
                line.did_something_unsaved();
                return Ok(());
            }
        };
        if text.trim().is_empty() {
            line.did_something_unsaved();
            if has_any_text(&input["questions"]) || kind == EntryKind::Shown && has_any_text(&input)
            {
                line.unknown.add(&[&"tool".into(), &name.into()]);
            }
        }
        line.part(1, &call["call_id"], Who::Agent, kind, text);
        Ok(())
    }

    /// A script's calls have an ID of their own, and only this record.
    fn ran(item: &Value, line: &mut Line) {
        let is_scripted = item["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("exec-"));
        if !is_scripted || item["tool"] != "send_to_user" {
            return;
        }
        let words = item["arguments"]["message"].as_str().unwrap_or_default();
        let (who, kind) = (Who::Agent, EntryKind::Shown);
        let entry = line.part(1, &item["id"], who, kind, words.to_owned());
        if entry.is_none() && has_any_text(&item["arguments"]) {
            line.unknown.add(&[&"tool".into(), &item["tool"]]);
        }
    }

    fn answer(&mut self, output: &Value, line: &mut Line) {
        let id = output["call_id"].as_str().unwrap_or_default();
        let Some(questions) = self.dialogs.remove(id) else {
            return;
        };
        let given = output["output"].as_str().unwrap_or_default();
        let given: Value = serde_json::from_str(given).unwrap_or_default();
        let questions = questions.as_array().into_iter().flatten();
        let answers: Vec<_> = questions
            .filter_map(|q| {
                let answer = given["answers"].get(q["id"].as_str()?)?;
                Some(tools::answered(q["question"].as_str()?, &answer["answers"]))
            })
            .collect();
        let (call, answers) = (&output["call_id"], answers.join("\n\n"));
        line.part(1, call, Who::Human, EntryKind::Answer, answers);
    }
}

/// Codex has two tools for questions, and one of them has other names for the same things.
fn questions(questions: &Value) -> Value {
    let question = |q: &Value| {
        let options = q["options"].as_array().into_iter().flatten();
        let options = options.map(|o| match o {
            Value::String(label) => json!({ "label": label }),
            other => other.clone(),
        });
        json!({
            "id": q["id"],
            "question": q["question"].as_str().or(q["title"].as_str()),
            "options": options.collect::<Vec<_>>(),
        })
    };
    let questions = questions.as_array().into_iter().flatten();
    questions.map(question).collect()
}

#[cfg(test)]
#[path = "codex_tests.rs"]
mod tests;
