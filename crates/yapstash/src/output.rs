use serde_json::Value;
use std::io::{self, Write};

fn many(n: u64, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}
fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or("")
}
fn about(chat: &Value) -> String {
    let deleted = (chat["state"] == "deleted").then_some("deleted");
    let keys = ["app", "kind", "project", "model"];
    let known = keys.iter().filter_map(|k| chat[k].as_str()).chain(deleted);
    let mut summary = known.collect::<Vec<_>>().join(" · ");
    if let Some(branch) = chat["branch"].as_str() {
        summary.push_str(" · branch ");
        summary.push_str(branch);
    }
    for link in chat["pull_requests"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        summary.push_str(" · ");
        summary.push_str(link);
    }
    summary
}

pub fn plain(result: &Value) -> io::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    let counts = [("message_count", "message"), ("title_count", "title")];
    let counts = counts.map(|(key, what)| Some(many(result[key].as_u64()?, what)));
    let counts: Vec<_> = counts.into_iter().flatten().collect();
    let is_words = result["scope"] == "words";
    match result["page_messages"].as_u64() {
        _ if is_words => {
            let chats = result["returned"].as_u64().unwrap_or(0);
            write!(out, "{} on this page", many(chats, "chat"))?;
        }
        Some(n) => write!(out, "{} on this page", many(n, "result"))?,
        None => write!(out, "{}", counts.join(" and "))?,
    }
    if let Some(n) = result["chat_count"].as_u64() {
        write!(out, " in {}", many(n, "chat"))?;
    }
    if let Some(complete) = result["complete"].as_bool() {
        let how = match complete {
            true => "complete",
            false if result["next_cursor"].is_string() => "more on the next page",
            false => "incomplete, see below",
        };
        write!(out, "  ·  {how}")?;
    }
    match result["saved_at"].as_str() {
        Some(time) => writeln!(out, "  ·  last saved {time}, saved chats only")?,
        None => writeln!(out, "  ·  no save has finished yet")?,
    }
    if let Some(bad) = result["unreadable_records"].as_array() {
        writeln!(
            out,
            "Skipped {}. --json lists them",
            many(bad.len() as u64, "unreadable log record")
        )?;
    }
    if let Some(chats) = result["unreadable_chats"].as_array() {
        const NAMED: usize = 5;
        writeln!(
            out,
            "Could not read all of {}. --json says why",
            many(chats.len() as u64, "saved chat")
        )?;
        for chat in chats.iter().take(NAMED) {
            writeln!(out, "  {}  {:?}", text(chat, "chat"), text(chat, "title"))?;
        }
        if chats.len() > NAMED {
            writeln!(out, "  and {} more", chats.len() - NAMED)?;
        }
    }
    if let Some(n) = result["missing_parts"].as_u64() {
        writeln!(
            out,
            "{} of the saved chats could not be read and may have more. Search for exact text to see which",
            many(n, "part")
        )?;
    }
    if let Some(n) = result["omitted_groups"].as_u64().filter(|n| *n > 0) {
        writeln!(out, "{} left out by --limit", many(n, "chat"))?;
    }
    if let Some(sources) = result["by_source"].as_object().filter(|s| !s.is_empty()) {
        let sources = sources.iter().map(|(source, n)| format!("{source} {n}"));
        write!(out, "By app: {}", sources.collect::<Vec<_>>().join(", "))?;
        if let Some(n) = result["typed_while_agent_worked"]
            .as_u64()
            .filter(|n| *n > 0)
        {
            write!(out, "  ·  {n} typed while the agent was working")?;
        }
        writeln!(out)?;
    }
    if !result["terms"].is_null() {
        writeln!(out, "Per term {}", result["terms"])?;
    }
    for chat in result["chats"].as_array().into_iter().flatten() {
        described(&mut out, chat)?;
    }
    for row in result["results"].as_array().unwrap() {
        match row["chat"].as_str() {
            Some(_) if is_words => {
                let asked = result["words"].as_array().map_or(0, Vec::len);
                matched(&mut out, row, asked)?;
            }
            Some(_) => counted(&mut out, row)?,
            None => shown(&mut out, row)?,
        }
    }
    if let Some(token) = result["next_cursor"].as_str() {
        writeln!(out, "Next page: repeat with --cursor {token}")?;
    }
    out.flush()
}

fn described(out: &mut impl Write, chat: &Value) -> io::Result<()> {
    let name = |chat: &Value| format!("{}  {:?}", text(chat, "chat"), text(chat, "title"));
    writeln!(out, "Chat {}", name(chat))?;
    writeln!(
        out,
        "  {}  ·  {} to {}",
        about(chat),
        text(chat, "started_at"),
        text(chat, "last_at")
    )?;
    if !chat["started_by"].is_null() {
        writeln!(out, "  Started by {}", name(&chat["started_by"]))?;
    }
    if let Some(n) = chat["started_count"].as_u64().filter(|n| *n > 0) {
        let list = chat["started"].as_array();
        let how = if list.is_some() {
            ":"
        } else {
            ". Read the whole chat for the list"
        };
        writeln!(out, "  Started {}{how}", many(n, "chat"))?;
        for started in list.into_iter().flatten() {
            writeln!(out, "    {}  ({})", name(started), about(started))?;
        }
    }
    Ok(())
}

fn matched(out: &mut impl Write, row: &Value, asked: usize) -> io::Result<()> {
    writeln!(
        out,
        "{} of {}  {}  {:?}  ({})  last {}",
        row["words"],
        many(asked as u64, "word"),
        text(row, "chat"),
        text(row, "title"),
        about(row),
        text(row, "last_time")
    )?;
    match text(row, "who") {
        "title" => Ok(()),
        _ => shown(out, row),
    }
}

fn counted(out: &mut impl Write, row: &Value) -> io::Result<()> {
    write!(
        out,
        "{:>5}  {}  {:?}  ({})  last {} {}",
        row["messages"],
        text(row, "chat"),
        text(row, "title"),
        about(row),
        text(row, "last_ref"),
        text(row, "last_time")
    )?;
    if let Some(n) = row["assistants_after_last_human"].as_u64() {
        write!(out, "  {n} assistants after")?;
    }
    if !row["terms"].is_null() {
        write!(out, "  {}", row["terms"])?;
    }
    writeln!(out)
}

fn shown(out: &mut impl Write, row: &Value) -> io::Result<()> {
    let who = text(row, "who");
    write!(out, "[{}] {} {who}", text(row, "ref"), text(row, "time"))?;
    if who == "title" {
        write!(out, " ({})", about(row))?;
    } else {
        if row["kind"] != "main" {
            write!(out, " ({})", text(row, "kind"))?;
        }
        if let Some(to) = row["to"].as_str() {
            write!(out, " to {to}")?;
        }
        if let Some(kind) = row["type"].as_str().filter(|k| *k != "message") {
            write!(out, " [{kind}]")?;
        }
        if row["state"] == "deleted" {
            write!(out, " [deleted chat]")?;
        }
    }
    if row["clipped"] == true {
        write!(out, " [excerpt]")?;
    }
    writeln!(
        out,
        "  {}",
        text(row, "text").replace(|ch: char| ch.is_control() && ch != '\n' && ch != '\t', " ")
    )
}
