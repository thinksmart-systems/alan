//! Disposable projections of owner files. Nothing here is a source of truth:
//! every value is re-derived from aP reads and can be dropped at any time.

use std::hash::{DefaultHasher, Hash, Hasher};

use alan_agent_protocol::{UiNoticeKind, UiNoticeSnapshot};
use serde_json::Value;

/// Upper bound on transcript messages kept per instance (tail of the Tape).
pub const MAX_MESSAGES: usize = 200;
/// Upper bound on Action receipts kept per instance.
pub const MAX_ACTIONS: usize = 40;

pub fn content_hash<T: Hash>(value: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    User,
    Command,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Message {
    pub role: Role,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Activity {
    #[default]
    Unknown,
    Idle,
    Running,
    Paused,
}

impl Activity {
    pub fn parse(bytes: &[u8]) -> Self {
        let state = serde_json::from_slice::<Value>(bytes)
            .ok()
            .and_then(|v| v.get("state").and_then(Value::as_str).map(str::to_string));
        match state.as_deref() {
            Some("idle") => Self::Idle,
            Some("running") => Self::Running,
            Some("paused") => Self::Paused,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Idle => "idle",
            Self::Running => "working",
            Self::Paused => "paused",
        }
    }
}

/// One Action receipt (`actions/<id>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionReceipt {
    pub id: String,
    pub name: String,
    pub status: String,
    pub title: String,
}

impl ActionReceipt {
    pub fn from_files(id: &str, name: &str, status: &str, result: &str) -> Self {
        let title = serde_json::from_str::<Value>(result)
            .ok()
            .and_then(|v| v.get("title").and_then(Value::as_str).map(str::to_string))
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| name.trim().to_string());
        Self {
            id: id.to_string(),
            name: name.trim().to_string(),
            status: status.trim().to_string(),
            title,
        }
    }

    pub fn running(&self) -> bool {
        self.status == "running"
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RequestKind {
    /// Choice among options; answered as `{"choice": "<option>"}`.
    Confirmation,
    /// Free-form or structured answer; this preview answers with plain text.
    Input,
}

/// One pending `requests/<id>` owned by an Agent Process.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PendingRequest {
    pub id: String,
    pub raw_kind: String,
    pub kind: RequestKind,
    pub title: String,
    pub detail: Option<String>,
    pub reason: Option<String>,
    pub capability: Option<String>,
    pub options: Vec<String>,
    pub default_option: Option<String>,
    pub has_questions: bool,
    /// The one question of a single-field form this GUI can answer.
    pub question: Option<Question>,
}

/// A single structured question (`text`, `single_select` or `boolean`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Question {
    pub id: String,
    pub prompt: String,
    pub kind: String,
    /// `(wire value, label)` pairs.
    pub options: Vec<(String, String)>,
}

fn single_question(payload: &Value) -> Option<Question> {
    let questions = payload.get("questions")?.as_array()?;
    let [q] = questions.as_slice() else {
        return None;
    };
    let kind = q
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("text")
        .to_string();
    if !matches!(kind.as_str(), "text" | "single_select" | "boolean") {
        return None;
    }
    let field = |k: &str| q.get(k).and_then(Value::as_str).map(str::to_string);
    let mut options: Vec<(String, String)> = q
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|o| {
            let value = o.get("value")?.as_str()?.to_string();
            let label = o
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or(&value)
                .to_string();
            Some((value, label))
        })
        .collect();
    if kind == "boolean" && options.is_empty() {
        options = vec![("true".into(), "Yes".into()), ("false".into(), "No".into())];
    }
    Some(Question {
        id: field("id")?,
        prompt: field("prompt")
            .or_else(|| field("label"))
            .unwrap_or_default(),
        kind,
        options,
    })
}

impl PendingRequest {
    /// Build from the owner's `kind`, `prompt` and `options` files.
    pub fn from_files(id: &str, kind: &str, prompt: &str, options: &str) -> Self {
        let payload = serde_json::from_str::<Value>(options).unwrap_or(Value::Null);
        let raw_kind = kind.trim().to_string();
        let request_kind = match raw_kind.as_str() {
            "confirmation" | "task_budget_extension" => RequestKind::Confirmation,
            other if other.ends_with("_confirmation") => RequestKind::Confirmation,
            _ => RequestKind::Input,
        };
        let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::to_string);
        let details = payload.get("details");
        let detail = match request_kind {
            RequestKind::Confirmation => text(details.filter(|d| d.is_string())),
            RequestKind::Input => Some(prompt.trim().to_string()).filter(|p| !p.is_empty()),
        };
        Self {
            id: id.to_string(),
            kind: request_kind,
            title: text(payload.get("title")).unwrap_or_else(|| prompt.trim().to_string()),
            detail,
            reason: text(
                details
                    .and_then(|d| d.get("policy"))
                    .and_then(|p| p.get("reason")),
            ),
            capability: text(details.and_then(|d| d.get("capability"))),
            options: payload
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            default_option: text(payload.get("default_option")),
            has_questions: payload
                .get("questions")
                .and_then(Value::as_array)
                .is_some_and(|q| !q.is_empty()),
            question: single_question(&payload),
            raw_kind,
        }
    }

    /// Options shown to the human, in owner order; confirmations default to
    /// approve/reject only when the owner published none.
    pub fn choices(&self) -> Vec<String> {
        if self.kind == RequestKind::Confirmation && self.options.is_empty() {
            return vec!["approve".into(), "reject".into()];
        }
        self.options.clone()
    }

    /// Whether this GUI can answer it faithfully; multi-question forms stay in
    /// the terminal until the GUI has a form renderer.
    pub fn answerable_here(&self) -> bool {
        !self.has_questions || self.question.is_some()
    }

    /// Quick answers: owner options, or the single question's choices.
    pub fn quick_answers(&self) -> Vec<(String, String)> {
        match &self.question {
            Some(q) => q.options.clone(),
            None => self
                .options
                .iter()
                .map(|o| (o.clone(), o.clone()))
                .collect(),
        }
    }

    /// Exact bytes for `requests/<id>/response`, matching the TUI encoders.
    pub fn response_bytes(&self, answer: &str) -> Vec<u8> {
        match self.kind {
            RequestKind::Confirmation => serde_json::json!({ "choice": answer })
                .to_string()
                .into_bytes(),
            RequestKind::Input => match &self.question {
                Some(q) => {
                    let value = match (q.kind.as_str(), answer.trim()) {
                        ("boolean", "true") => Value::Bool(true),
                        ("boolean", "false") => Value::Bool(false),
                        (_, trimmed) => Value::String(trimmed.to_string()),
                    };
                    let mut map = serde_json::Map::new();
                    map.insert(q.id.clone(), value);
                    Value::Object(map).to_string().into_bytes()
                }
                None => answer.as_bytes().to_vec(),
            },
        }
    }
}

/// Human wording for owner option ids; ids stay the wire value.
pub fn option_label(option: &str) -> String {
    match option.to_ascii_lowercase().as_str() {
        "approve" | "allow" => "Allow once".into(),
        "allow_session" => "Allow for this session".into(),
        "allow_persistent" => "Always allow".into(),
        "reject" | "deny" => "Reject".into(),
        other => {
            let spaced = other.replace('_', " ");
            let mut chars = spaced.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        }
    }
}

pub fn is_reject(option: &str) -> bool {
    matches!(option.to_ascii_lowercase().as_str(), "reject" | "deny")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanStep {
    pub content: String,
    pub status: String,
}

pub fn parse_plan(bytes: &[u8]) -> Vec<PlanStep> {
    serde_json::from_slice::<Value>(bytes)
        .ok()
        .and_then(|v| v.get("items").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|item| {
            Some(PlanStep {
                content: item.get("content")?.as_str()?.to_string(),
                status: item
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("pending")
                    .to_string(),
            })
        })
        .collect()
}

pub fn plan_glyph(status: &str) -> &'static str {
    match status {
        "completed" => "✓",
        "in_progress" => "→",
        _ => "○",
    }
}

/// Consumption figures from `machine/ui/usage`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub context_tokens: u64,
    pub context_window: u64,
    pub session_tokens: u64,
}

pub fn parse_usage(bytes: &[u8]) -> Option<Usage> {
    let v = serde_json::from_slice::<Value>(bytes).ok()?;
    let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    let usage = Usage {
        context_tokens: n("context_tokens"),
        context_window: n("context_window"),
        session_tokens: n("session_input_tokens") + n("session_output_tokens"),
    };
    (usage.context_window > 0 || usage.session_tokens > 0).then_some(usage)
}

/// Caps from `machine/ui/budget`, kept separate from consumption.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Budget {
    pub elapsed_secs: u64,
    pub max_secs: u64,
    pub tool_calls: u64,
    pub max_tool_calls: u64,
    pub model_calls: u64,
    pub max_model_calls: u64,
}

pub fn parse_budget(bytes: &[u8]) -> Option<Budget> {
    let v = serde_json::from_slice::<Value>(bytes).ok()?;
    let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    let budget = Budget {
        elapsed_secs: n("elapsed_secs"),
        max_secs: n("max_secs"),
        tool_calls: n("tool_calls"),
        max_tool_calls: n("max_tool_calls"),
        model_calls: n("model_calls"),
        max_model_calls: n("max_model_calls"),
    };
    (budget.max_secs > 0).then_some(budget)
}

pub fn compact_tokens(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

pub fn compact_secs(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m{:02}s", secs / 60, secs % 60),
        _ => format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60),
    }
}

/// Tail of the Tape's JSONL messages, ignoring other record kinds.
pub fn parse_tape(bytes: &[u8], limit: usize) -> Vec<Message> {
    let text = String::from_utf8_lossy(bytes);
    let mut messages: Vec<Message> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| v.get("kind").and_then(Value::as_str) == Some("message"))
        .filter_map(|v| {
            let content = v.get("content")?.as_str()?.to_string();
            if content.trim().is_empty() {
                return None;
            }
            let role = match v.get("role")?.as_str()? {
                "user" if v.get("input_intent").and_then(Value::as_str) == Some("command") => {
                    Role::Command
                }
                "user" => Role::User,
                "assistant" => Role::Assistant,
                _ => return None,
            };
            Some(Message {
                role,
                text: content,
            })
        })
        .collect();
    if messages.len() > limit {
        messages.drain(..messages.len() - limit);
    }
    messages
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProcessNode {
    pub pid: u64,
    pub agent_path: String,
    pub parent_pid: Option<u64>,
    pub status: String,
    pub isolation: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RouteEdge {
    pub from: String,
    pub to: String,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TapeKind {
    Input,
    Output,
    Tool,
    Checkpoint,
    System,
}

impl TapeKind {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Input => "INPUT",
            Self::Output => "OUTPUT",
            Self::Tool => "TOOL",
            Self::Checkpoint => "CHECKPOINT",
            Self::System => "STATE",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TapeFrame {
    pub index: usize,
    pub kind: TapeKind,
    pub label: String,
    pub summary: String,
    pub body: String,
    pub checkpoint_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchInfo {
    pub name: String,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeNotice {
    pub kind: &'static str,
    pub message: String,
    pub is_error: bool,
}

pub fn parse_notice(bytes: &[u8]) -> Option<RuntimeNotice> {
    let snap = serde_json::from_slice::<UiNoticeSnapshot>(bytes).ok()?;
    let message = snap.message.trim().to_string();
    if snap.kind == UiNoticeKind::None || message.is_empty() {
        return None;
    }
    let (kind, is_error) = match snap.kind {
        UiNoticeKind::None => return None,
        UiNoticeKind::Error => ("error", true),
        UiNoticeKind::Warning => ("warning", false),
        UiNoticeKind::Rollback => ("rollback", false),
        UiNoticeKind::Compaction => ("compaction", false),
        UiNoticeKind::MemoryFlush => ("memory", false),
    };
    Some(RuntimeNotice {
        kind,
        message,
        is_error,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FsPreview {
    pub path: String,
    pub content: String,
    pub truncated: bool,
}

/// Structured view of `machine/tape` frames for the Turing Machine `Tape` tab.
pub fn parse_tape_frames(bytes: &[u8], limit: usize) -> Vec<TapeFrame> {
    let text = String::from_utf8_lossy(bytes);
    let mut frames: Vec<TapeFrame> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .enumerate()
        .map(|(i, v)| {
            let raw_kind = v
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("record")
                .to_string();
            let role = v.get("role").and_then(Value::as_str).unwrap_or("");
            let kind = match (raw_kind.as_str(), role) {
                ("message", "user") => TapeKind::Input,
                ("message", "assistant") => TapeKind::Output,
                ("tool_call" | "tool_result" | "action", _) => TapeKind::Tool,
                ("checkpoint", _) => TapeKind::Checkpoint,
                _ => TapeKind::System,
            };
            let label = match (raw_kind.as_str(), role) {
                ("message", "user") => "User input".to_string(),
                ("message", "assistant") => "Assistant output".to_string(),
                ("tool_call", _) => v
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|n| format!("Tool · {n}"))
                    .unwrap_or_else(|| "Tool call".into()),
                ("checkpoint", _) => "Checkpoint".to_string(),
                _ => raw_kind.clone(),
            };
            let body = v
                .get("content")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| serde_json::to_string_pretty(&v).unwrap_or_default());
            let summary = body
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or(&label)
                .trim()
                .chars()
                .take(88)
                .collect();
            let checkpoint_id = v
                .get("checkpoint_id")
                .or_else(|| v.get("id"))
                .and_then(Value::as_str)
                .filter(|_| kind == TapeKind::Checkpoint)
                .map(str::to_string);
            TapeFrame {
                index: i + 1,
                kind,
                label,
                summary,
                body,
                checkpoint_id,
            }
        })
        .collect();
    if frames.len() > limit {
        frames.drain(..frames.len() - limit);
    }
    frames
}

/// Parse one `BranchRecord` file at `/mnt/branch/branches/<id>`.
pub fn parse_branch_record(fallback_id: &str, bytes: &[u8]) -> BranchInfo {
    let fallback = fallback_id.trim();
    let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
        return BranchInfo {
            name: fallback.to_string(),
            status: "unknown".into(),
        };
    };
    let name = v
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_string();
    let status = v
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_string();
    BranchInfo { name, status }
}

/// Recent cross-agent handoff decisions from `/mnt/route/log`.
pub fn parse_route_log(bytes: &[u8], limit: usize) -> Vec<RouteEdge> {
    let text = String::from_utf8_lossy(bytes);
    let mut edges: Vec<RouteEdge> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                let msg = v.get("message");
                let to = v
                    .get("port")
                    .or_else(|| v.get("to"))
                    .and_then(Value::as_str)
                    .unwrap_or("root")
                    .to_string();
                let from = msg
                    .and_then(|m| m.get("source_stream"))
                    .or_else(|| v.get("from"))
                    .or_else(|| v.get("source"))
                    .or_else(|| v.get("rule"))
                    .and_then(Value::as_str)
                    .unwrap_or("root")
                    .to_string();
                let label = msg
                    .and_then(|m| m.get("kind"))
                    .or_else(|| v.get("rule"))
                    .or_else(|| v.get("message_type"))
                    .or_else(|| v.get("kind"))
                    .or_else(|| v.get("reason"))
                    .and_then(Value::as_str)
                    .unwrap_or("route")
                    .to_string();
                RouteEdge { from, to, label }
            } else {
                RouteEdge {
                    from: "root".into(),
                    to: "route".into(),
                    label: line.trim().chars().take(60).collect(),
                }
            }
        })
        .collect();
    if edges.len() > limit {
        edges.drain(..edges.len() - limit);
    }
    edges
}

/// UTF-8 decoder for `io/output` chunks that may split code points.
#[derive(Default)]
pub struct Utf8Carry {
    pending: Vec<u8>,
}

impl Utf8Carry {
    pub fn push(&mut self, chunk: &[u8]) -> String {
        self.pending.extend_from_slice(chunk);
        match std::str::from_utf8(&self.pending) {
            Ok(text) => {
                let out = text.to_string();
                self.pending.clear();
                out
            }
            Err(err) if err.error_len().is_none() => {
                let valid = err.valid_up_to();
                let out = String::from_utf8_lossy(&self.pending[..valid]).into_owned();
                self.pending.drain(..valid);
                out
            }
            Err(_) => {
                let out = String::from_utf8_lossy(&self.pending).into_owned();
                self.pending.clear();
                out
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tape_keeps_message_tail_and_marks_commands() {
        let tape = br#"{"version":1,"kind":"message","role":"user","content":"hi"}
{"version":1,"kind":"tool_call","role":"assistant","content":"x"}
{"version":1,"kind":"message","role":"user","content":"ls","input_intent":"command"}
{"version":1,"kind":"message","role":"assistant","content":"done"}
not json
"#;
        let all = parse_tape(tape, 10);
        assert_eq!(all.len(), 3);
        assert_eq!(all[1].role, Role::Command);
        let tail = parse_tape(tape, 1);
        assert_eq!(
            tail,
            vec![Message {
                role: Role::Assistant,
                text: "done".into()
            }]
        );
    }

    #[test]
    fn confirmation_requests_answer_with_choice_json() {
        let options = r#"{"title":"Run cargo test","options":["approve","allow_session","reject"],
            "default_option":"approve","details":{"capability":"exec","policy":{"reason":"writes target/"}}}"#;
        let req = PendingRequest::from_files("r3", "tool_confirmation\n", "prompt", options);
        assert_eq!(req.kind, RequestKind::Confirmation);
        assert_eq!(req.title, "Run cargo test");
        assert_eq!(req.reason.as_deref(), Some("writes target/"));
        assert_eq!(req.capability.as_deref(), Some("exec"));
        assert_eq!(req.choices().len(), 3);
        assert_eq!(
            req.response_bytes("approve"),
            br#"{"choice":"approve"}"#.to_vec()
        );
        assert!(req.answerable_here());
    }

    #[test]
    fn input_requests_answer_with_text_and_forms_stay_in_terminal() {
        let req = PendingRequest::from_files("r1", "yield", "Which branch?", "");
        assert_eq!(req.kind, RequestKind::Input);
        assert_eq!(req.detail.as_deref(), Some("Which branch?"));
        assert_eq!(req.response_bytes("main"), b"main".to_vec());
        let form = PendingRequest::from_files(
            "r2",
            "structured_input",
            "Fill",
            r#"{"questions":[{"id":"a"},{"id":"b"}]}"#,
        );
        assert!(!form.answerable_here());
        let single = PendingRequest::from_files(
            "r5",
            "structured_input",
            "Pick",
            r#"{"questions":[{"id":"suite","label":"Suite","prompt":"Which suite?",
                "kind":"single_select","options":[{"value":"unit","label":"Unit"}]}]}"#,
        );
        assert!(single.answerable_here());
        assert_eq!(
            single.quick_answers(),
            vec![("unit".to_string(), "Unit".to_string())]
        );
        assert_eq!(
            single.response_bytes("unit"),
            br#"{"suite":"unit"}"#.to_vec()
        );
        let bare = PendingRequest::from_files("r4", "confirmation", "Ok?", "{}");
        assert_eq!(bare.choices(), vec!["approve", "reject"]);
    }

    #[test]
    fn option_labels_are_human_and_ids_stay_wire_values() {
        assert_eq!(option_label("approve"), "Allow once");
        assert_eq!(option_label("allow_session"), "Allow for this session");
        assert_eq!(option_label("extend_budget"), "Extend budget");
        assert!(is_reject("Reject"));
    }

    #[test]
    fn snapshots_parse_or_report_unknown() {
        assert_eq!(
            Activity::parse(br#"{"version":1,"state":"running"}"#),
            Activity::Running
        );
        assert_eq!(Activity::parse(b"{}"), Activity::Unknown);
        let plan = parse_plan(
            br#"{"version":1,"items":[{"id":"1","content":"Scope","status":"completed"},
            {"id":"2","content":"Edit","status":"in_progress"}]}"#,
        );
        assert_eq!(plan.len(), 2);
        assert_eq!(plan_glyph(&plan[1].status), "→");
        assert!(parse_budget(br#"{"version":1}"#).is_none());
        let usage = parse_usage(br#"{"version":1,"context_tokens":9900,"context_window":1100000}"#)
            .unwrap();
        assert_eq!(compact_tokens(usage.context_tokens), "9.9k");
        assert_eq!(compact_secs(734), "12m14s");
    }

    #[test]
    fn action_title_falls_back_to_name() {
        let a = ActionReceipt::from_files("a1", "bash\n", "completed\n", r#"{"title":"ls -la"}"#);
        assert_eq!(a.title, "ls -la");
        let b = ActionReceipt::from_files("a2", "read_file", "running", "");
        assert_eq!(b.title, "read_file");
        assert!(b.running());
    }

    #[test]
    fn utf8_carry_rejoins_split_code_points() {
        let bytes = "你好".as_bytes();
        let mut carry = Utf8Carry::default();
        assert_eq!(carry.push(&bytes[..2]), "");
        assert_eq!(carry.push(&bytes[2..4]), "你");
        assert_eq!(carry.push(&bytes[4..]), "好");
    }

    #[test]
    fn tape_frames_and_route_log_parse_cleanly() {
        let tape = br#"{"version":1,"kind":"message","role":"user","content":"run tests"}
{"version":1,"kind":"tool_call","name":"bash","content":"cargo test"}
{"version":1,"kind":"checkpoint","id":"cp-4","content":"verified baseline"}
"#;
        let frames = parse_tape_frames(tape, 10);
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].kind, TapeKind::Input);
        assert_eq!(frames[1].label, "Tool · bash");
        assert_eq!(frames[2].checkpoint_id.as_deref(), Some("cp-4"));

        let routes = parse_route_log(
            br#"{"from":"root","port":"worker-42","message_type":"handoff"}
{"version":1,"port":"root","rule":"50-workstream-handoff-result","message":{"kind":"handoff_result","source_stream":"worker-1"}}"#,
            10,
        );
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0].to, "worker-42");
        assert_eq!(routes[1].from, "worker-1");
        assert_eq!(routes[1].to, "root");
        assert_eq!(routes[1].label, "handoff_result");
    }

    #[test]
    fn branch_record_parses_published_status_and_id() {
        let selected = parse_branch_record(
            "cand-1",
            br#"{"version":1,"id":"cand-1","root":"abc","status":"selected"}"#,
        );
        assert_eq!(selected.name, "cand-1");
        assert_eq!(selected.status, "selected");

        let active = parse_branch_record("cand-2", br#"{"status":"active"}"#);
        assert_eq!(active.name, "cand-2");
        assert_eq!(active.status, "active");

        let invalid = parse_branch_record("cand-3", b"");
        assert_eq!(invalid.name, "cand-3");
        assert_eq!(invalid.status, "unknown");
    }
}
