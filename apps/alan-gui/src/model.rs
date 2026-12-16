//! Disposable projections of owner files. Nothing here is a source of truth:
//! every value is re-derived from aP reads and can be dropped at any time.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

use alan_agent_protocol::{
    InputIntent, UiBudgetSnapshot, UiNoticeKind, UiNoticeSnapshot, UiUsageSnapshot,
};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MountChip {
    pub path: PathBuf,
    pub read_write: bool,
    pub grant_id: Option<String>,
    pub namespace_path: Option<String>,
}

impl MountChip {
    pub fn new(path: PathBuf, read_write: bool) -> Self {
        Self {
            path,
            read_write,
            grant_id: None,
            namespace_path: None,
        }
    }

    pub fn with_grant(mut self, grant_id: String, namespace_path: String) -> Self {
        self.grant_id = Some(grant_id);
        self.namespace_path = Some(namespace_path);
        self
    }

    pub fn mode_label(&self) -> &'static str {
        if self.read_write { "RW" } else { "RO" }
    }

    pub fn display_name(&self) -> String {
        self.path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MountedGrantRef {
    pub grant_id: String,
    pub namespace_path: String,
    pub read_write: bool,
}

impl MountedGrantRef {
    pub fn mode_label(&self) -> &'static str {
        if self.read_write { "RW" } else { "RO" }
    }
}

/// Formats approved Host Mount Service grants for `{agent}/io/input` strictly
/// using logical `namespace_path` / `grant_id` and mode (never raw Host OS paths).
pub fn format_prompt_with_mounts(body: &str, mounts: &[MountChip]) -> String {
    let lines: Vec<String> = mounts
        .iter()
        .filter_map(|m| {
            let mode = m.mode_label();
            match (&m.namespace_path, &m.grant_id) {
                (Some(ns), Some(id)) => Some(format!("- {ns} ({mode}, grant: {id})")),
                (Some(ns), None) => Some(format!("- {ns} ({mode})")),
                (None, Some(id)) => Some(format!("- grant:{id} ({mode})")),
                (None, None) => None,
            }
        })
        .collect();
    if lines.is_empty() {
        return body.to_string();
    }
    format!("{body}\n\n[Mounted namespace paths]\n{}", lines.join("\n"))
}

/// Parse composer or queued submission prefix (`!cmd` -> `Command`, `:prompt` -> `ForceAgent`).
pub fn parse_submission_intent(raw: &str) -> Result<(InputIntent, String), &'static str> {
    let (intent, body) = alan_agent_protocol::parse_input_prefix(raw.trim_start());
    if body.trim().is_empty() {
        return Err(match intent {
            InputIntent::Command => "Enter a command after !",
            InputIntent::ForceAgent => "Enter a prompt after :",
            InputIntent::Agent => "Message cannot be empty",
        });
    }
    Ok((intent, body.to_string()))
}

/// Verify that a live `/mnt/host-mount/grants/<id>/record` JSON payload is active
/// and matches both the expected namespace path and requested access mode.
pub fn grant_record_matches(bytes: &[u8], expected_ns_path: &str, read_write: bool) -> bool {
    let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    let expected_access = if read_write {
        "read_write"
    } else {
        "read_only"
    };
    v.get("active").and_then(Value::as_bool) == Some(true)
        && v.get("namespace_path").and_then(Value::as_str) == Some(expected_ns_path)
        && v.get("access").and_then(Value::as_str) == Some(expected_access)
}

/// Returns `true` only when a branch check summary fragment explicitly reports a
/// passing check without any failing/error/pending/cancelled outcome.
pub fn is_passing_branch_check(summary: &str) -> bool {
    let tokens: Vec<String> = summary
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '✓' && c != '✔')
        .filter(|t| !t.is_empty())
        .map(|t| t.to_ascii_lowercase())
        .collect();
    if tokens.is_empty() {
        return false;
    }

    let mut saw_positive = false;
    for (idx, token) in tokens.iter().enumerate() {
        let prev = idx
            .checked_sub(1)
            .and_then(|i| tokens.get(i))
            .map(String::as_str);
        if matches!(
            token.as_str(),
            "fail"
                | "failed"
                | "failing"
                | "failure"
                | "failures"
                | "error"
                | "errors"
                | "errored"
                | "panic"
                | "panicked"
                | "broken"
                | "cancelled"
                | "canceled"
                | "timeout"
                | "timed_out"
                | "skipped"
                | "pending"
                | "running"
                | "aborted"
        ) {
            if prev != Some("0") {
                return false;
            }
            continue;
        }
        if matches!(
            token.as_str(),
            "ok" | "pass" | "passed" | "passing" | "succeeded" | "success" | "green" | "✓" | "✔"
        ) && !matches!(prev, Some("0" | "not" | "no"))
        {
            saw_positive = true;
        }
    }
    saw_positive
}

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
    pub command_id: Option<String>,
    pub output: Option<(i32, String)>,
    pub role: Role,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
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
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ActionReceipt {
    pub id: String,
    pub name: String,
    pub status: String,
    pub title: String,
    pub command: Option<String>,
    pub in_current_turn: bool,
}

impl ActionReceipt {
    pub fn from_files(id: &str, name: &str, status: &str, result: &str) -> Self {
        let trimmed_name = name.trim().to_string();
        let parsed = serde_json::from_str::<Value>(result).ok();
        let title = parsed
            .as_ref()
            .and_then(|v| v.get("title").and_then(Value::as_str).map(str::to_string))
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| trimmed_name.clone());
        // A Bash title can contain just the first line of a longer script.
        // Use the command presentation or an explicit legacy command only.
        let command = parsed.as_ref().and_then(|v| {
            if !matches!(
                trimmed_name.as_str(),
                "bash" | "exec" | "shell" | "command" | "run_command"
            ) {
                return None;
            }
            let presentation = &v["presentation"];
            let cmd = if presentation["form"] == "command" {
                presentation.get("cmdline")
            } else {
                v.get("command").or_else(|| v.get("cmd"))
            };
            cmd.and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
        let status = status.trim();
        let contradicted = parsed.as_ref().is_some_and(|v| {
            v["success"] == false
                || v["outcome"]["success"] == false
                || [&v["exit_code"], &v["presentation"]["exit_code"]]
                    .into_iter()
                    .any(|code| !code.is_null() && code.as_i64() != Some(0))
        });
        let status = if Self::is_success(status) && contradicted {
            "failed"
        } else {
            status
        };
        Self {
            id: id.to_string(),
            name: trimmed_name,
            status: status.to_string(),
            title,
            command,
            in_current_turn: true,
        }
    }

    fn is_success(status: &str) -> bool {
        matches!(status, "ok" | "completed" | "succeeded" | "done")
    }

    pub fn succeeded(&self) -> bool {
        Self::is_success(&self.status)
    }

    pub fn running(&self) -> bool {
        self.status == "running"
    }

    pub fn glyph(&self) -> &'static str {
        if self.running() {
            "●"
        } else if self.succeeded() {
            "✓"
        } else {
            "–"
        }
    }
}

// A recovered dialogue has display-only user messages without submission IDs.
// Restored action receipts are republished after them, independently of turn order.
fn user_input_admitted(line: &str) -> Option<bool> {
    let v = serde_json::from_str::<Value>(line).ok()?;
    (v["kind"] == "message" && v["role"] == "user").then(|| {
        v["submission_id"]
            .as_str()
            .is_some_and(|id| !id.trim().is_empty())
    })
}

/// Tag `actions` with whether each action belongs to the current/latest turn
/// (created since the last `TapeKind::Input` boundary in `{agent}/machine/tape`),
/// by correlating `tape:<len>` and `action:<id>` records in `{agent}/events`.
pub fn tag_current_turn_actions(
    actions: &mut [ActionReceipt],
    tape_bytes: &[u8],
    events_bytes: &[u8],
) {
    let mut total_inputs = 0usize;
    let mut admitted = false;
    for line in String::from_utf8_lossy(tape_bytes).lines() {
        if let Some(live) = user_input_admitted(line) {
            total_inputs += 1;
            admitted = live;
        }
    }
    if !admitted {
        for action in actions {
            action.in_current_turn = false;
        }
        return;
    }

    let events_text = String::from_utf8_lossy(events_bytes);
    let mut tape_cursor = 0usize;
    let mut seen_inputs = 0usize;
    let mut saw_tape_event = false;
    let mut action_turn: HashMap<String, usize> = HashMap::new();

    for line in events_text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(len_str) = line.strip_prefix("tape:") {
            let Ok(len) = len_str.parse::<usize>() else {
                continue;
            };
            saw_tape_event = true;
            let end = tape_cursor.saturating_add(len);
            if end > tape_bytes.len() {
                seen_inputs = total_inputs.saturating_add(1);
                tape_cursor = tape_bytes.len();
                continue;
            }
            let slice = String::from_utf8_lossy(&tape_bytes[tape_cursor..end]);
            for tape_line in slice.lines() {
                if user_input_admitted(tape_line).is_some() {
                    seen_inputs += 1;
                }
            }
            tape_cursor = end;
        } else if let Some(id) = line.strip_prefix("action:") {
            let id = id.trim();
            if !id.is_empty() {
                action_turn.entry(id.to_string()).or_insert(seen_inputs);
            }
        }
    }

    if !saw_tape_event {
        for action in actions {
            action.in_current_turn = false;
        }
        return;
    }

    for action in actions {
        action.in_current_turn = action_turn.get(&action.id).copied() == Some(total_inputs);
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
#[derive(Clone, Debug, Default)]
pub struct Usage {
    pub input_tokens: u64,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: u64,
    pub reasoning_tokens: Option<u64>,
    pub context_tokens: u64,
    pub context_window: u64,
    pub session_tokens: u64,
    pub session_input_tokens: u64,
    pub session_cached_input_tokens: Option<u64>,
    pub session_output_tokens: u64,
    pub cost_usd: Option<f64>,
    pub session_cost_usd: Option<f64>,
}

impl PartialEq for Usage {
    fn eq(&self, other: &Self) -> bool {
        self.input_tokens == other.input_tokens
            && self.cached_input_tokens == other.cached_input_tokens
            && self.output_tokens == other.output_tokens
            && self.reasoning_tokens == other.reasoning_tokens
            && self.context_tokens == other.context_tokens
            && self.context_window == other.context_window
            && self.session_tokens == other.session_tokens
            && self.session_input_tokens == other.session_input_tokens
            && self.session_cached_input_tokens == other.session_cached_input_tokens
            && self.session_output_tokens == other.session_output_tokens
            && self.cost_usd.map(f64::to_bits) == other.cost_usd.map(f64::to_bits)
            && self.session_cost_usd.map(f64::to_bits) == other.session_cost_usd.map(f64::to_bits)
    }
}

impl Eq for Usage {}

pub fn parse_usage(bytes: &[u8]) -> Option<Usage> {
    let snap = serde_json::from_slice::<UiUsageSnapshot>(bytes).ok()?;
    let usage = Usage {
        input_tokens: snap.input_tokens,
        cached_input_tokens: snap.cached_input_tokens,
        output_tokens: snap.output_tokens,
        reasoning_tokens: snap.reasoning_tokens,
        context_tokens: snap.context_tokens,
        context_window: snap.context_window,
        session_tokens: snap.session_input_tokens + snap.session_output_tokens,
        session_input_tokens: snap.session_input_tokens,
        session_cached_input_tokens: snap.session_cached_input_tokens,
        session_output_tokens: snap.session_output_tokens,
        cost_usd: snap.cost_usd,
        session_cost_usd: snap.session_cost_usd,
    };
    (usage.context_window > 0
        || usage.session_tokens > 0
        || usage.input_tokens > 0
        || usage.output_tokens > 0
        || usage.cost_usd.is_some()
        || usage.session_cost_usd.is_some())
    .then_some(usage)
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
    let snap = serde_json::from_slice::<UiBudgetSnapshot>(bytes).ok()?;
    let budget = Budget {
        elapsed_secs: snap.elapsed_secs,
        max_secs: snap.max_secs,
        tool_calls: snap.tool_calls,
        max_tool_calls: snap.max_tool_calls,
        model_calls: snap.model_calls,
        max_model_calls: snap.max_model_calls,
    };
    (budget.max_secs > 0
        || budget.elapsed_secs > 0
        || budget.tool_calls > 0
        || budget.max_tool_calls > 0
        || budget.model_calls > 0
        || budget.max_model_calls > 0)
        .then_some(budget)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IsolationBacking {
    Cow,
    GitWorktree,
    Shared,
    ReadOnly,
}

impl IsolationBacking {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cow => "CoW",
            Self::GitWorktree => "git-worktree",
            Self::Shared => "Shared",
            Self::ReadOnly => "RO",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "native_cow" | "cow" | "clonefile" | "ficlone" => Some(Self::Cow),
            "git_worktree" | "git-worktree" | "worktree" => Some(Self::GitWorktree),
            "shared" | "shared_queue" | "read_write" | "rw" => Some(Self::Shared),
            "ro" | "read_only" | "read-only" => Some(Self::ReadOnly),
            _ => None,
        }
    }
}

/// Honest per-turn / session telemetry projected strictly from owner files.
#[derive(Clone, Debug, Default)]
pub struct TurnTelemetry {
    pub elapsed_ms: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub turns: Option<u64>,
    pub tool_count: Option<u64>,
    pub isolation: Option<IsolationBacking>,
    pub executed_commands: Vec<String>,
}

impl PartialEq for TurnTelemetry {
    fn eq(&self, other: &Self) -> bool {
        self.elapsed_ms == other.elapsed_ms
            && self.input_tokens == other.input_tokens
            && self.output_tokens == other.output_tokens
            && self.cache_tokens == other.cache_tokens
            && self.cost_usd.map(f64::to_bits) == other.cost_usd.map(f64::to_bits)
            && self.turns == other.turns
            && self.tool_count == other.tool_count
            && self.isolation == other.isolation
            && self.executed_commands == other.executed_commands
    }
}

impl Eq for TurnTelemetry {}

impl Hash for TurnTelemetry {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.elapsed_ms.hash(state);
        self.input_tokens.hash(state);
        self.output_tokens.hash(state);
        self.cache_tokens.hash(state);
        self.cost_usd.map(f64::to_bits).hash(state);
        self.turns.hash(state);
        self.tool_count.hash(state);
        self.isolation.hash(state);
        self.executed_commands.hash(state);
    }
}

pub fn build_turn_telemetry(
    usage: Option<&Usage>,
    budget: Option<&Budget>,
    tape_frames: &[TapeFrame],
    actions: &[ActionReceipt],
    branches: &[BranchInfo],
    _grants: &[String],
) -> TurnTelemetry {
    let elapsed_ms = budget
        .filter(|b| b.elapsed_secs > 0)
        .and_then(|b| b.elapsed_secs.checked_mul(1000));
    // Per-turn fields never inherit session totals.
    let input_tokens = usage.map(|u| u.input_tokens).filter(|n| *n > 0);
    let output_tokens = usage.map(|u| u.output_tokens).filter(|n| *n > 0);
    let cache_tokens = usage.and_then(|u| u.cached_input_tokens).filter(|n| *n > 0);
    let cost_usd = usage.and_then(|u| u.cost_usd).filter(|c| *c > 0.0);

    let turn_count = tape_frames
        .iter()
        .filter(|f| f.kind == TapeKind::Input)
        .count() as u64;
    let turns = (turn_count > 0).then_some(turn_count);

    let tool_from_budget = budget.map(|b| b.tool_calls).filter(|&n| n > 0);
    let tool_from_actions = (!actions.is_empty()).then_some(actions.len() as u64);
    let tool_from_tape = {
        let count = tape_frames
            .iter()
            .filter(|f| f.kind == TapeKind::Tool)
            .count() as u64;
        (count > 0).then_some(count)
    };
    let tool_count = tool_from_budget.or(tool_from_actions).or(tool_from_tape);

    // A mount grant describes access, never the execution backing.
    let isolation = selected_candidate(branches).and_then(|b| b.backing_kind);

    let mut executed_commands = Vec::new();
    for frame in tape_frames {
        if frame.is_command {
            let cmd = frame.body.trim();
            if !cmd.is_empty() && !executed_commands.iter().any(|c| c == cmd) {
                executed_commands.push(cmd.to_string());
            }
        }
    }
    for action in actions {
        if let Some(cmd) = &action.command
            && !executed_commands.iter().any(|c| c == cmd)
        {
            executed_commands.push(cmd.clone());
        }
    }
    if executed_commands.len() > 16 {
        executed_commands.drain(..executed_commands.len() - 16);
    }

    TurnTelemetry {
        elapsed_ms,
        input_tokens,
        output_tokens,
        cache_tokens,
        cost_usd,
        turns,
        tool_count,
        isolation,
        executed_commands,
    }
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

pub fn compact_ms(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else {
        compact_secs(ms / 1_000)
    }
}

pub fn compact_cost(usd: f64) -> String {
    if usd < 0.01 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

/// Tail of the Tape's JSONL messages, ignoring other record kinds.
pub fn parse_tape(bytes: &[u8], limit: usize) -> Vec<Message> {
    tape_with_ids(bytes, limit).0
}

pub(crate) fn tape_with_ids(bytes: &[u8], limit: usize) -> (Vec<Message>, Vec<String>) {
    let mut ids = Vec::new();
    let text = String::from_utf8_lossy(bytes);
    let mut messages: Vec<Message> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| v["kind"] == "message")
        .filter_map(|v| {
            let content = v.get("content")?.as_str()?.to_string();
            if content.trim().is_empty() {
                return None;
            }
            let role = match v.get("role")?.as_str()? {
                "user" if v["input_intent"] == "command" => Role::Command,
                "user" => Role::User,
                "assistant" => Role::Assistant,
                _ => return None,
            };
            if matches!(role, Role::User | Role::Command)
                && let Some(id) = v.get("submission_id").and_then(Value::as_str)
            {
                ids.push(id.to_owned());
            }
            Some(Message {
                command_id: v["submission_id"]
                    .as_str()
                    .filter(|s| role == Role::Command && !s.is_empty())
                    .map(str::to_owned),
                output: None,
                role,
                text: content,
            })
        })
        .collect();
    if messages.len() > limit {
        messages.drain(..messages.len() - limit);
    }
    (messages, ids)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProcessNode {
    pub pid: u64,
    pub agent_path: String,
    pub parent_pid: Option<u64>,
    pub status: String,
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
    Rollback(usize),
    System,
}

impl TapeKind {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Input => "Input",
            Self::Output => "Output",
            Self::Tool => "Tool",
            Self::Checkpoint => "Checkpoint",
            Self::Rollback(_) => "Rollback",
            Self::System => "State",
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
    pub is_command: bool,
    pub rollback_turns: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ChangedFile {
    pub kind: String,
    pub path: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Delivery {
    #[default]
    Unknown,
    Prepared,
    Applying,
    Applied,
    Conflict,
    RecoveryRequired,
}
impl Delivery {
    pub fn label(self) -> &'static str {
        match self {
            Self::Prepared => "Prepared",
            Self::Applying => "Applying",
            Self::Applied => "Applied",
            Self::Conflict => "Conflict",
            Self::RecoveryRequired => "Recovery required",
            Self::Unknown => "Delivery unknown",
        }
    }
}
pub(crate) fn selected_candidate(branches: &[BranchInfo]) -> Option<&BranchInfo> {
    let mut selected = branches.iter().filter(|b| b.status == "selected");
    let b = selected.next()?;
    (selected.next().is_none()
        && b.root.is_some()
        && (b.base.is_some() || b.workspace_ref.is_some()))
    .then_some(b)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BranchInfo {
    pub name: String,
    pub root: Option<String>,
    pub delivery: Delivery,
    pub status: String,
    pub base: Option<String>,
    pub backing_kind: Option<IsolationBacking>,
    pub workspace_ref: Option<String>,
    pub summary: Option<String>,
    pub diff_summary: Option<String>,
    pub checks_summary: Option<String>,
    pub changed_files: Vec<ChangedFile>,
    pub diff_lines: Vec<String>,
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
    if snap.version != alan_agent_protocol::UI_SURFACE_VERSION
        || snap.kind == UiNoticeKind::None
        || message.is_empty()
    {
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
            let is_command = raw_kind == "message"
                && role == "user"
                && v.get("input_intent").and_then(Value::as_str) == Some("command")
                && v["content"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty() && !s.contains('\0'));
            let kind = match (raw_kind.as_str(), role) {
                ("message", "user") => TapeKind::Input,
                ("message", "assistant") => TapeKind::Output,
                ("tool_call" | "tool_result" | "action", _) => TapeKind::Tool,
                ("checkpoint", _) => TapeKind::Checkpoint,
                ("rollback", _) => TapeKind::Rollback(
                    v["turns"]
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .unwrap_or(usize::MAX),
                ),
                _ => TapeKind::System,
            };
            let label = match (raw_kind.as_str(), role) {
                ("message", "user") if is_command => "Command input".to_string(),
                ("message", "user") => "User input".to_string(),
                ("message", "assistant") => "Assistant output".to_string(),
                ("tool_call", _) => v
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|n| format!("Tool · {n}"))
                    .unwrap_or_else(|| "Tool call".into()),
                ("checkpoint", _) => "Checkpoint".to_string(),
                ("rollback", _) => "Rolled back in memory".to_string(),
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
                is_command,
                rollback_turns: None,
            }
        })
        .collect();
    if frames.len() > limit {
        frames.drain(..frames.len() - limit);
    }
    // Compute turns required to roll back to each checkpoint (after) or input (inclusive).
    let mut input_turns_after = 0usize;
    let mut removed = 0usize;
    for frame in frames.iter_mut().rev() {
        match frame.kind {
            TapeKind::Rollback(count) => removed = removed.saturating_add(count),
            TapeKind::Input if removed > 0 => removed -= 1,
            TapeKind::Checkpoint if removed > 0 => {}
            TapeKind::Input => {
                input_turns_after += 1;
                frame.rollback_turns = Some(input_turns_after);
            }
            TapeKind::Checkpoint => {
                frame.rollback_turns = (input_turns_after > 0).then_some(input_turns_after);
            }
            _ => {}
        }
    }
    frames
}

pub fn turns_to_rollback_to_frame(frames: &[TapeFrame], frame_index: usize) -> Option<usize> {
    frames
        .iter()
        .find(|f| f.index == frame_index)
        .and_then(|f| f.rollback_turns)
}

fn parse_changed_files_from_diff_summary(diff_summary: &str) -> Vec<ChangedFile> {
    let mut files = Vec::new();
    let list_part = diff_summary
        .split_once("): ")
        .map(|(_, rest)| rest)
        .unwrap_or(diff_summary);
    for token in list_part.split(',') {
        let trimmed = token.trim();
        if trimmed.is_empty() || trimmed.starts_with("(+") {
            continue;
        }
        let mut parts = trimmed.splitn(2, ' ');
        if let (Some(kind), Some(path)) = (parts.next(), parts.next())
            && matches!(kind, "A" | "M" | "D" | "R")
            && !path.trim().is_empty()
        {
            files.push(ChangedFile {
                kind: kind.to_string(),
                path: path.trim().to_string(),
            });
        }
    }
    files
}

fn parse_diff_lines(diff_summary: Option<&str>, patch_text: Option<&str>) -> Vec<String> {
    if let Some(patch) = patch_text {
        let lines: Vec<String> = patch.lines().take(200).map(str::to_string).collect();
        if !lines.is_empty() {
            return lines;
        }
    }
    diff_summary
        .map(|d| d.lines().take(200).map(str::to_string).collect())
        .unwrap_or_default()
}

/// Parse one `BranchRecord` file at `/mnt/branch/branches/<id>` (or `/mnt/branch/selected`).
pub fn parse_branch_record(fallback_id: &str, bytes: &[u8]) -> BranchInfo {
    let fallback = fallback_id.trim();
    let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
        return BranchInfo {
            name: fallback.to_string(),
            root: None,
            delivery: Delivery::Unknown,
            status: "unknown".into(),
            base: None,
            backing_kind: None,
            workspace_ref: None,
            summary: None,
            diff_summary: None,
            checks_summary: None,
            changed_files: Vec::new(),
            diff_lines: Vec::new(),
        };
    };
    let opt_str = |key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let name = opt_str("id").unwrap_or_else(|| fallback.to_string());
    let status = opt_str("status").unwrap_or_else(|| "unknown".into());
    let base = opt_str("base");
    let backing_kind = opt_str("backing_kind").and_then(|raw| IsolationBacking::parse(&raw));
    let workspace_ref = opt_str("workspace_ref");
    let summary = opt_str("summary");
    let diff_summary = opt_str("diff_summary");
    let checks_summary = opt_str("checks_summary");
    let patch_text = opt_str("patch");
    let changed_files = diff_summary
        .as_deref()
        .map(parse_changed_files_from_diff_summary)
        .unwrap_or_default();
    let diff_lines = parse_diff_lines(diff_summary.as_deref(), patch_text.as_deref());
    let root = opt_str("root").filter(|s| {
        s.strip_prefix("sha256:")
            .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    });
    let delivery =
        if root.is_some() && workspace_ref.is_some() && v["version"] == 1 && v["id"] == fallback {
            match v["delivery"].as_str() {
                Some("prepared") => Delivery::Prepared,
                Some("applying") => Delivery::Applying,
                Some("applied") => Delivery::Applied,
                Some("conflict") => Delivery::Conflict,
                Some("recovery_required") => Delivery::RecoveryRequired,
                _ => Delivery::Unknown,
            }
        } else {
            Delivery::Unknown
        };
    BranchInfo {
        name,
        root,
        delivery,
        status,
        base,
        backing_kind,
        workspace_ref,
        summary,
        diff_summary,
        checks_summary,
        changed_files,
        diff_lines,
    }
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
        assert_eq!(parse_tape(tape, 1), all[2..]);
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
    fn action_marks_must_not_credit_failed_or_incomplete_attempts() {
        for status in [
            "failed",
            "cancelled",
            "error",
            "paused",
            "unknown",
            "",
            "terminated",
            "timed_out",
        ] {
            let item = ActionReceipt::from_files("a1", "bash", status, "{}");
            assert!(!item.succeeded());
            assert_ne!(item.glyph(), "✓");
        }
        let item = ActionReceipt::from_files(
            "a1",
            "bash",
            "completed",
            r#"{"exit_code":0,"presentation":{"exit_code":1}}"#,
        );
        assert_eq!(item.status, "failed");
        assert_ne!(item.glyph(), "✓");
        let done = ActionReceipt::from_files("a1", "read_file", "completed", "{}");
        assert_eq!(done.glyph(), "✓");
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
    fn rollback_markers_exclude_removed_inputs_and_checkpoints_from_later_targets() {
        let frames = parse_tape_frames(
            br#"{"kind":"message","role":"user","content":"one"}
{"kind":"checkpoint","id":"kept"}
{"kind":"message","role":"user","content":"two"}
{"kind":"checkpoint","id":"gone"}
{"kind":"message","role":"user","content":"three"}
{"kind":"rollback","turns":1}
{"kind":"rollback","turns":1}
{"kind":"message","role":"user","content":"four"}"#,
            32,
        );
        let targets: Vec<_> = frames.iter().map(|f| f.rollback_turns).collect();
        assert_eq!(
            targets,
            [Some(2), Some(1), None, None, None, None, None, Some(1)]
        );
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

    #[test]
    fn branch_record_extracts_diff_summary_and_changed_files() {
        let branch = parse_branch_record(
            "cand-cow",
            br#"{
                "version": 1,
                "id": "cand-cow",
                "base": "base",
                "status": "selected",
                "backing_kind": "native_cow",
                "workspace_ref": "ws-1",
                "summary": "Refactored telemetry",
                "diff_summary": "2 file(s) changed (+1 ~1 -0): A src/changes_view.rs, M src/model.rs",
                "checks_summary": "cargo test ok"
            }"#,
        );
        assert_eq!(branch.backing_kind, Some(IsolationBacking::Cow));
        assert_eq!(branch.workspace_ref.as_deref(), Some("ws-1"));
        assert_eq!(branch.changed_files.len(), 2);
        assert_eq!(
            branch.changed_files[0],
            ChangedFile {
                kind: "A".into(),
                path: "src/changes_view.rs".into(),
            }
        );
        assert_eq!(
            branch.changed_files[1],
            ChangedFile {
                kind: "M".into(),
                path: "src/model.rs".into(),
            }
        );
        assert!(!branch.diff_lines.is_empty());
    }

    #[test]
    fn honest_turn_telemetry_projects_real_data_only() {
        let empty = build_turn_telemetry(None, None, &[], &[], &[], &[]);
        assert_eq!(empty, TurnTelemetry::default());

        let usage = parse_usage(
            br#"{
                "version": 1,
                "input_tokens": 1200,
                "cached_input_tokens": 400,
                "output_tokens": 350,
                "context_tokens": 1200,
                "context_window": 200000,
                "cost_usd": 0.0125
            }"#,
        )
        .unwrap();
        let budget = parse_budget(
            br#"{"version": 1, "elapsed_secs": 14, "tool_calls": 3, "model_calls": 2}"#,
        )
        .unwrap();
        let tape = br#"{"version":1,"kind":"message","role":"user","content":"cargo test","input_intent":"command"}
{"version":1,"kind":"checkpoint","id":"cp-1","content":"pass"}
{"version":1,"kind":"message","role":"user","content":"summarize"}
"#;
        let frames = parse_tape_frames(tape, 10);
        assert_eq!(frames[0].rollback_turns, Some(2));
        assert_eq!(frames[1].rollback_turns, Some(1));
        assert_eq!(frames[2].rollback_turns, Some(1));
        assert_eq!(turns_to_rollback_to_frame(&frames, 2), Some(1));

        let actions = vec![ActionReceipt::from_files(
            "a1",
            "bash",
            "completed",
            r#"{"title":"Bash git status -s","presentation":{"form":"command","cmdline":"git status -s","exit_code":0}}"#,
        )];
        let branch = parse_branch_record(
            "cand-1",
            br#"{"id":"cand-1","status":"selected","base":"base","root":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","backing_kind":"git_worktree"}"#,
        );
        let telemetry = build_turn_telemetry(
            Some(&usage),
            Some(&budget),
            &frames,
            &actions,
            &[branch],
            &["/mnt/project · read_only".into()],
        );
        assert_eq!(telemetry.elapsed_ms, Some(14_000));
        assert_eq!(telemetry.input_tokens, Some(1200));
        assert_eq!(telemetry.output_tokens, Some(350));
        assert_eq!(telemetry.cache_tokens, Some(400));
        assert_eq!(telemetry.cost_usd, Some(0.0125));
        assert_eq!(telemetry.turns, Some(2));
        assert_eq!(telemetry.tool_count, Some(3));
        assert_eq!(telemetry.isolation, Some(IsolationBacking::GitWorktree));
        assert_eq!(
            telemetry.executed_commands,
            vec!["cargo test".to_string(), "git status -s".to_string()]
        );
        assert_eq!(compact_ms(450), "450ms");
        assert_eq!(compact_ms(14_000), "14s");
        assert_eq!(compact_cost(0.0042), "$0.0042");
        assert_eq!(compact_cost(0.125), "$0.12");

        let zero_usage = parse_usage(
            br#"{
                "version": 1,
                "input_tokens": 0,
                "output_tokens": 0,
                "context_tokens": 0,
                "context_window": 200000,
                "cost_usd": 0.0
            }"#,
        )
        .unwrap();
        let zero_tel = build_turn_telemetry(Some(&zero_usage), None, &[], &[], &[], &[]);
        assert_eq!(zero_tel.cost_usd, None);
        let totals=parse_usage(br#"{"version":1,"session_input_tokens":300,"session_output_tokens":450,"session_cost_usd":1.0,"session_cached_input_tokens":200}"#).unwrap();
        let turn = build_turn_telemetry(
            Some(&totals),
            None,
            &[],
            &[],
            &[],
            &["/mnt/code · rw".into()],
        );
        assert_eq!(turn, TurnTelemetry::default());
        assert_eq!(totals.session_tokens, 750);
    }

    #[test]
    fn mount_prompt_formatting_never_exposes_host_paths() {
        let chips = vec![
            MountChip::new(PathBuf::from("/Users/alice/secret-docs"), false)
                .with_grant("request-2".into(), "/mnt/project-request-2".into()),
            MountChip::new(PathBuf::from("/Users/alice/private-repo"), true)
                .with_grant("request-3".into(), "/mnt/project-request-3".into()),
            MountChip::new(PathBuf::from("/Users/alice/unresolved"), false),
        ];
        let prompt = format_prompt_with_mounts("Review notes", &chips);
        assert!(prompt.contains("/mnt/project-request-2 (RO, grant: request-2)"));
        assert!(prompt.contains("/mnt/project-request-3 (RW, grant: request-3)"));
        assert!(!prompt.contains("/Users/"));
        assert!(!prompt.contains("secret-docs"));
        assert!(!prompt.contains("private-repo"));
        assert!(!prompt.contains("unresolved"));
        assert_eq!(format_prompt_with_mounts("Plain", &[]), "Plain");
    }

    #[test]
    fn parse_submission_intent_handles_prefixes_and_rejects_empty_command() {
        assert_eq!(
            parse_submission_intent("!pwd"),
            Ok((InputIntent::Command, "pwd".into()))
        );
        assert_eq!(
            parse_submission_intent("   !cargo test"),
            Ok((InputIntent::Command, "cargo test".into()))
        );
        assert_eq!(
            parse_submission_intent("!!literal"),
            Ok((InputIntent::Command, "!literal".into()))
        );
        assert_eq!(
            parse_submission_intent(":force"),
            Ok((InputIntent::ForceAgent, "force".into()))
        );
        assert_eq!(
            parse_submission_intent("  hello agent"),
            Ok((InputIntent::Agent, "hello agent".into()))
        );
        assert!(parse_submission_intent("!").is_err());
        assert!(parse_submission_intent("!   ").is_err());
        assert!(parse_submission_intent("   !   ").is_err());
        assert!(parse_submission_intent(":").is_err());
        assert!(parse_submission_intent(":   ").is_err());
        assert!(parse_submission_intent("   ").is_err());
    }

    #[test]
    fn restored_actions_are_not_checks_for_the_latest_turn() {
        let recovered =
            br#"{"kind":"message","role":"user","content":"cargo test","input_intent":"command"}
{"kind":"message","role":"user","content":"summarize"}
"#;
        let mut actions = vec![ActionReceipt::from_files(
            "a0",
            "bash",
            "completed",
            r#"{"command":"cargo test"}"#,
        )];
        let events = format!("tape:{}\naction:a0\n", recovered.len());
        tag_current_turn_actions(&mut actions, recovered, events.as_bytes());
        assert!(!actions[0].in_current_turn);

        let input = br#"{"kind":"message","role":"user","submission_id":"s4","content":"run tests"}
"#;
        let tape = [recovered.as_slice(), input.as_slice()].concat();
        let events = format!("{events}tape:{}\naction:a1\n", input.len());
        actions.push(ActionReceipt::from_files(
            "a1",
            "bash",
            "failed",
            r#"{"command":"cargo test"}"#,
        ));
        tag_current_turn_actions(&mut actions, &tape, events.as_bytes());
        assert!(!actions[0].in_current_turn);
        assert!(actions[1].in_current_turn);
    }

    #[test]
    fn tag_current_turn_actions_scopes_to_latest_user_input() {
        let u1 = br#"{"version":1,"kind":"message","role":"user","submission_id":"s1","content":"run tests"}
"#;
        let a1 = br#"{"version":1,"kind":"message","role":"assistant","content":"tests passed"}
"#;
        let u2 = br#"{"version":1,"kind":"message","role":"user","submission_id":"s2","content":"edit file"}
"#;
        let a2 = br#"{"version":1,"kind":"message","role":"assistant","content":"edited"}
"#;
        let mut tape = Vec::new();
        tape.extend_from_slice(u1);
        tape.extend_from_slice(a1);
        tape.extend_from_slice(u2);
        tape.extend_from_slice(a2);

        let events = format!(
            "tape:{}\naction:a0\ntape:{}\ntape:{}\naction:a1\naction:a2\ntape:{}\n",
            u1.len(),
            a1.len(),
            u2.len(),
            a2.len(),
        );
        let mut actions = vec![
            ActionReceipt::from_files("a0", "bash", "completed", r#"{"command":"cargo test"}"#),
            ActionReceipt::from_files("a1", "edit_file", "completed", "{}"),
            ActionReceipt::from_files("a2", "bash", "failed", r#"{"command":"cargo test"}"#),
        ];
        tag_current_turn_actions(&mut actions, &tape, events.as_bytes());
        assert!(!actions[0].in_current_turn);
        assert!(actions[1].in_current_turn);
        assert!(actions[2].in_current_turn);

        // Turn with no actions in the latest turn excludes earlier turn's check.
        let u3 = br#"{"version":1,"kind":"message","role":"user","submission_id":"s3","content":"summarize"}
"#;
        tape.extend_from_slice(u3);
        let events_no_new_action = format!("{events}tape:{}\n", u3.len());
        tag_current_turn_actions(&mut actions, &tape, events_no_new_action.as_bytes());
        assert!(actions.iter().all(|a| !a.in_current_turn));

        // Events lagging behind tape fails closed rather than leaking stale turn actions.
        tag_current_turn_actions(&mut actions, &tape, events.as_bytes());
        assert!(actions.iter().all(|a| !a.in_current_turn));
    }

    #[test]
    fn grant_record_matches_checks_active_namespace_path_and_access_mode() {
        let ro_record =
            br#"{"id":"g1","namespace_path":"/mnt/project-g1","access":"read_only","active":true}"#;
        assert!(grant_record_matches(ro_record, "/mnt/project-g1", false));
        assert!(!grant_record_matches(ro_record, "/mnt/project-g1", true));
        assert!(!grant_record_matches(
            ro_record,
            "/mnt/project-other",
            false
        ));

        let inactive_rw =
            br#"{"id":"g1","namespace_path":"/mnt/project-g1","access":"read_write","active":false}"#;
        assert!(!grant_record_matches(inactive_rw, "/mnt/project-g1", true));
    }

    #[test]
    fn passing_branch_check_requires_explicit_success_and_rejects_failures() {
        assert!(is_passing_branch_check("cargo test ok"));
        assert!(is_passing_branch_check("cargo test: 8 passed"));
        assert!(is_passing_branch_check(
            "cargo test -p alan-branchfs: 12 passed, 0 failed"
        ));
        assert!(is_passing_branch_check("all passed"));

        assert!(!is_passing_branch_check("cargo test: 2 failed"));
        assert!(!is_passing_branch_check("cargo test: 1 passed, 2 failed"));
        assert!(!is_passing_branch_check("cargo test failed"));
        assert!(!is_passing_branch_check("cargo test"));
        assert!(!is_passing_branch_check("cargo test: 0 passed"));
        assert!(!is_passing_branch_check("not ok"));
        assert!(!is_passing_branch_check("error running checks"));
    }
}
