//! Disposable projections of owner files. Nothing here is a source of truth:
//! every value is re-derived from aP reads and can be dropped at any time.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

use alan_agent_protocol::{InputIntent, UiNoticeKind, UiNoticeSnapshot};
use serde_json::Value;

mod evaluation;
pub(crate) use evaluation::Evaluation;
mod quota;
mod tape;
mod telemetry;

pub use quota::*;
pub(crate) use quota::{merge_live_and_cached_quota, select_compact_windows};
pub(crate) use tape::tape_with_ids;
pub use tape::*;
pub use telemetry::*;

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

pub fn content_hash<T: Hash>(value: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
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
        use alan_agent_protocol::{UI_SURFACE_VERSION, UiActivitySnapshot, UiActivityState};

        match serde_json::from_slice::<UiActivitySnapshot>(bytes)
            .ok()
            .filter(|snapshot| snapshot.version == UI_SURFACE_VERSION)
            .map(|snapshot| snapshot.state)
        {
            Some(UiActivityState::Idle) => Self::Idle,
            Some(UiActivityState::Running) => Self::Running,
            Some(UiActivityState::Paused) => Self::Paused,
            None => Self::Unknown,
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
    pub review: Option<String>,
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
    /// Optional `/mnt/browser` takeover or high-impact metadata.
    pub browser: Option<crate::browser::BrowserYieldMeta>,
    /// Optional `/mnt/package` Agent-staged package or upgrade Yield metadata.
    pub quartermaster: Option<crate::quartermaster::QuartermasterYieldMeta>,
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
            "confirmation" | "task_budget_extension" | "browser_takeover" => {
                RequestKind::Confirmation
            }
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
            review: None,
            id: id.to_string(),
            kind: request_kind,
            title: text(payload.get("title")).unwrap_or_else(|| prompt.trim().to_string()),
            detail,
            reason: text(
                details
                    .and_then(|d| d.get("policy"))
                    .and_then(|p| p.get("reason")),
            )
            .or_else(|| text(details.and_then(|d| d.get("reason"))))
            .or_else(|| text(payload.get("reason"))),
            capability: text(details.and_then(|d| d.get("capability")))
                .or_else(|| text(payload.get("capability"))),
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
            browser: crate::browser::parse_browser_yield_metadata(&raw_kind, prompt, &payload),
            quartermaster: crate::quartermaster::QuartermasterYieldMeta::parse_from_request(
                &payload,
            ),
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

impl BranchInfo {
    pub(crate) fn has_diff(&self) -> bool {
        !self.changed_files.is_empty() || !self.diff_lines.is_empty()
    }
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
    // The Host also publishes a summary for an unchanged workspace.
    let diff_summary = opt_str("diff_summary").filter(|s| s != "0 files changed (+0 ~0 -0)");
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

#[cfg(test)]
#[path = "model/tests.rs"]
mod tests;
