use serde_json::Value;

pub fn shown(tool: &str, input: &Value) -> Option<String> {
    let text = |value: &Value| value.as_str().map_or(value.to_string(), str::to_owned);
    match tool {
        "ReportFindings" => {
            let all = input["findings"].as_array()?.iter().map(|finding| {
                let mut said = finding["file"].as_str().unwrap_or_default().to_owned();
                if let Some(line) = finding["line"].as_i64() {
                    said += &format!(":{line}");
                }
                said += &format!(" {}", finding["summary"].as_str().unwrap_or_default());
                let more = finding.as_object().into_iter().flatten();
                for (key, value) in more.filter(|(_, v)| !v.is_null()) {
                    if !matches!(key.as_str(), "file" | "line" | "summary") {
                        said += &format!("\n{key}: {}", text(value));
                    }
                }
                said
            });
            Some(all.collect::<Vec<_>>().join("\n\n"))
        }
        "SendUserFile" => {
            let caption = input["caption"].as_str().filter(|c| !c.trim().is_empty());
            let files = input["files"].as_array().into_iter().flatten().map(text);
            let lines = caption.map(str::to_owned).into_iter().chain(files);
            Some(lines.collect::<Vec<_>>().join("\n"))
        }
        _ => None,
    }
}

pub fn fields(report: &Value) -> Option<String> {
    let is_empty = report.is_null() || report.as_object().is_some_and(|fields| fields.is_empty());
    (!is_empty).then(|| format!("{report:#}"))
}

pub fn questions(questions: &Value) -> String {
    let mut lines = vec![];
    for q in questions.as_array().into_iter().flatten() {
        lines.push(q["question"].as_str().unwrap_or_default().to_owned());
        for option in q["options"].as_array().into_iter().flatten() {
            let label = option["label"].as_str().unwrap_or_default();
            match option["description"].as_str() {
                Some(more) if !more.is_empty() && more != label => {
                    lines.push(format!("- {label}: {more}"))
                }
                _ => lines.push(format!("- {label}")),
            }
            if let Some(preview) = option["preview"].as_str() {
                lines.push(preview.to_owned());
            }
        }
    }
    lines.join("\n")
}

/// A question with the answer that was given. T3 writes the two like this itself.
pub fn answered(question: &str, answer: &Value) -> String {
    let answer = match answer {
        Value::String(text) => text.clone(),
        Value::Array(picked) => picked
            .iter()
            .map(|p| p.as_str().map_or_else(|| p.to_string(), str::to_owned))
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    };
    format!("{question}\n{answer}")
}

pub fn late_answers(message: &str) -> Option<String> {
    let list = message
        .trim()
        .strip_prefix("<send_user_message_question_reply>")?
        .strip_suffix("</send_user_message_question_reply>")?;
    let list: Vec<Value> = serde_json::from_str(list).ok()?;
    let answers: Vec<_> = list
        .iter()
        .map(|a| answered(a["question"].as_str().unwrap_or_default(), &a["answer"]))
        .collect();
    Some(answers.join("\n\n"))
}

pub fn report(result: &str) -> Option<&str> {
    let inner = result
        .trim_start()
        .strip_prefix("<task ")
        .and_then(|r| r.split_once("<task_result>"))
        .and_then(|(_, r)| r.rsplit_once("</task_result>"))
        .map(|(r, _)| r);
    let report = inner.unwrap_or(result).trim();
    (!report.is_empty()).then_some(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn dialogs_are_kept_in_full() {
        let asked = json!([{"question": "Which?", "options": [
            {"label": "A", "description": "A"}, {"label": "B", "description": "The other"}]}]);
        assert_eq!(questions(&asked), "Which?\n- A\n- B: The other");
        assert_eq!(answered("Which?", &json!(["A", "B"])), "Which?\nA, B");
        let late = "<send_user_message_question_reply>\n[{\"question\":\"Which?\",\"answer\":\"B\"}]\n</send_user_message_question_reply>";
        assert_eq!(late_answers(late).as_deref(), Some("Which?\nB"));
        assert_eq!(late_answers("Which?"), None);
    }

    #[test]
    fn reports_lose_their_wrapping() {
        let wrapped = "<task id=\"ses_1\" state=\"completed\">\n<task_result>\nAll <b>\n</task_result>\n</task>";
        assert_eq!(report(wrapped), Some("All <b>"));
        assert_eq!(
            report("<task id=\"x\">\n<task_result>\n\n</task_result>"),
            None
        );
        assert_eq!(report("Plain\n"), Some("Plain"));
    }
}
