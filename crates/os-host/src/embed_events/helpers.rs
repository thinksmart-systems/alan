use alan_agent_protocol::UiEvent;
use serde::Deserialize;

#[derive(Debug, Default)]
pub(super) struct ActionTrack {
    pub(super) call_id: String,
    pub(super) name: String,
    pub(super) title: String,
    pub(super) started_emitted: bool,
    pub(super) last_preview: Option<String>,
    pub(super) finished_emitted: bool,
}

#[derive(Debug)]
pub(super) struct TapeAssistantTurn {
    pub(super) submission_id: Option<String>,
    pub(super) bytes_len: usize,
}

#[derive(Default)]
pub(super) struct ParsedRequestOptions {
    pub(super) title: Option<String>,
    pub(super) options: Vec<String>,
    pub(super) default_option: Option<String>,
    pub(super) questions: Option<Vec<serde_json::Value>>,
    pub(super) capability: Option<String>,
    pub(super) reason: Option<String>,
    pub(super) presentation: Option<serde_json::Value>,
}

#[derive(Deserialize)]
pub(super) struct TapeMessage {
    pub(super) role: String,
    #[serde(default)]
    pub(super) content: String,
    #[serde(default)]
    pub(super) submission_id: Option<String>,
}

pub(super) fn is_terminal_request_status(status: &str) -> bool {
    matches!(
        status.trim(),
        "answered" | "cancelled" | "rejected" | "closed"
    )
}

pub(super) fn parse_request_options(doc: Option<&serde_json::Value>) -> ParsedRequestOptions {
    let Some(doc) = doc else {
        return ParsedRequestOptions::default();
    };
    let details = doc.get("details");
    let title = doc
        .get("title")
        .or_else(|| details.and_then(|d| d.get("title")))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let options = doc
        .get("options")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let default_option = doc
        .get("default_option")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let questions = doc
        .get("questions")
        .and_then(serde_json::Value::as_array)
        .cloned();
    let capability = doc
        .get("capability")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            details
                .and_then(|d| d.get("capability"))
                .and_then(serde_json::Value::as_str)
        })
        .map(str::to_string);
    let reason = doc
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            details
                .and_then(|d| d.get("reason"))
                .and_then(serde_json::Value::as_str)
        })
        .map(str::to_string);
    let presentation = doc
        .get("presentation")
        .cloned()
        .or_else(|| details.and_then(|d| d.get("presentation")).cloned());

    ParsedRequestOptions {
        title,
        options,
        default_option,
        questions,
        capability,
        reason,
        presentation,
    }
}

pub(super) fn thinking_delta(previous: &str, current: &str) -> String {
    if let Some(suffix) = current.strip_prefix(previous) {
        return suffix.to_string();
    }
    if previous.is_empty() {
        return current.to_string();
    }
    // Streaming snapshots keep a trailing 2 KiB window; align overlap when the head shifts.
    for (idx, _) in current.char_indices() {
        let prefix = &current[..idx];
        if !prefix.is_empty() && previous.ends_with(prefix) {
            return current[idx..].to_string();
        }
    }
    if previous.ends_with(current) {
        return String::new();
    }
    current.to_string()
}

pub(super) fn take_valid_utf8_prefix(buf: &mut Vec<u8>, max_bytes: usize) -> String {
    let cap = buf.len().min(max_bytes);
    if cap == 0 {
        return String::new();
    }
    let slice = &buf[..cap];
    let take_len = match std::str::from_utf8(slice) {
        Ok(_) => cap,
        Err(err) => err.valid_up_to(),
    };
    if take_len == 0 {
        return String::new();
    }
    let out = String::from_utf8(buf[..take_len].to_vec()).expect("validated utf8 prefix");
    buf.drain(..take_len);
    out
}

pub(super) fn ui_buf_has_input_completed(buf: &[u8]) -> bool {
    let text = String::from_utf8_lossy(buf);
    text.lines().any(|line| {
        !line.is_empty()
            && matches!(
                serde_json::from_str::<UiEvent>(line),
                Ok(UiEvent::InputCompleted { .. })
            )
    })
}

pub(super) fn ui_buf_next_is_non_terminal(buf: &[u8]) -> bool {
    let Some(pos) = buf.iter().position(|byte| *byte == b'\n') else {
        return false;
    };
    let line = std::str::from_utf8(&buf[..pos]).unwrap_or("");
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    !matches!(
        serde_json::from_str::<UiEvent>(trimmed),
        Ok(UiEvent::InputCompleted { .. })
    )
}

pub(super) fn next_line(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let pos = buf.iter().position(|byte| *byte == b'\n')?;
    let mut line: Vec<u8> = buf.drain(..=pos).collect();
    if line.last() == Some(&b'\n') {
        line.pop();
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Some(line)
}
