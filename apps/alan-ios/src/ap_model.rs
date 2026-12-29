//! Disposable UI-free `aP` projections and owner-contract writes for `alan-ios`.
//!
//! Reads go strictly through `alan_shell::Shell` over the attached `aP`
//! namespace (`/agent/<pid>`, `requests/*`, `machine/ui/activity`, `machine/delegation`,
//! `io/output`, `machine/identity`). Writes are strictly bounded to the
//! client-allowed owner contracts (`requests/<id>/response`, `io/input`,
//! `machine/ctl`).

mod decisions;
mod receipts;
pub use receipts::MessageStatus;

use std::collections::HashMap;
use std::time::Duration;

use alan_agent_protocol::{
    InputIntent, InputMode, InputSource, UI_SURFACE_VERSION, UiActivitySnapshot, UiActivityState,
    UiModelSnapshot, UserInputRecord, parse_input_prefix,
};
use alan_ap::ErrorCode;
use alan_shell::Shell;
use anyhow::{Result, anyhow, ensure};
use serde_json::Value;

const ROOT_PID_PATH: &str = "/mnt/service-manager/units/root-agent/pid";
const MAX_DIFF_PREVIEW_BYTES: usize = 8 * 1024;
const MAX_STREAM_CHUNK_BYTES: u64 = 32 * 1024;
const SNAPSHOT_READ_TIMEOUT: Duration = Duration::from_secs(6);

/// Per-agent memory cap (256 KiB) for retained editorial tape entries.
pub const MAX_TAPE_BYTES_PER_AGENT: usize = 256 * 1024;

/// Turn activity from `machine/ui/activity`. The Process itself can keep
/// reporting `running` in `machine/status` between turns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WorkstreamActivity {
    #[default]
    Unknown,
    Idle,
    Running,
    Paused,
}

impl WorkstreamActivity {
    /// Only a supported AgentFS activity snapshot can enable steering.
    pub fn parse(bytes: &[u8]) -> Self {
        let Ok(activity) = serde_json::from_slice::<UiActivitySnapshot>(bytes) else {
            return Self::Unknown;
        };
        if activity.version != UI_SURFACE_VERSION {
            return Self::Unknown;
        }
        match activity.state {
            UiActivityState::Idle => Self::Idle,
            UiActivityState::Running => Self::Running,
            UiActivityState::Paused => Self::Paused,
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

/// ADR-0071 delegation state parsed from `{agent}/machine/delegation`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DelegationControl {
    /// Action verb (`"takeover"`, `"handback"`, `"grant"`).
    pub action: &'static str,
    /// Monotonic revision guarding against stale delegation control writes.
    pub revision: u64,
}

impl DelegationControl {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let (status, rev) = std::str::from_utf8(bytes).ok()?.trim().split_once(' ')?;
        let action = match status {
            "active" => "takeover",
            "waiting" => "grant",
            "held" => "handback",
            _ => return None,
        };
        Some(Self {
            action,
            revision: rev.parse().ok()?,
        })
    }
}

/// Classification of a pending Yield request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum YieldKind {
    /// Explicit confirmation choice (answered as `{"choice":"<option>"}`).
    Confirmation,
    /// Structured or free-text input prompt.
    Input,
}

/// A single-field structured question attached to an Input Yield.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct YieldQuestion {
    pub id: String,
    pub prompt: String,
    pub kind: String,
    pub options: Vec<(String, String)>,
}

/// One pending Yield triage card projected from `{agent}/requests/<id>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YieldCard {
    pub review: Option<String>,
    pub id: String,
    pub agent_path: String,
    pub raw_kind: String,
    pub kind: YieldKind,
    /// Whether resolving this Yield requires local FaceID/TouchID Owner Human confirmation.
    pub requires_biometric: bool,
    pub title: String,
    pub detail: Option<String>,
    /// Optional bounded diff or evidence preview loaded end-to-end over `aP`.
    pub diff_preview: Option<String>,
    pub reason: Option<String>,
    pub capability: Option<String>,
    pub options: Vec<String>,
    pub default_option: Option<String>,
    pub question: Option<YieldQuestion>,
    pub has_structured_questions: bool,
}

impl YieldCard {
    /// Construct a `YieldCard` from owner files (`kind`, `prompt`, `options`, optional `diff`).
    pub fn from_files(
        agent_path: &str,
        id: &str,
        raw_kind: &str,
        prompt: &str,
        options_json: &str,
        diff_preview: Option<String>,
    ) -> Self {
        let payload = serde_json::from_str::<Value>(options_json).unwrap_or(Value::Null);
        let raw_kind = raw_kind.trim().to_string();
        let kind = match raw_kind.as_str() {
            "confirmation" | "task_budget_extension" | "host_mount" | "host_mount_grant" => {
                YieldKind::Confirmation
            }
            other if other.ends_with("_confirmation") || other.ends_with("_grant") => {
                YieldKind::Confirmation
            }
            _ => YieldKind::Input,
        };
        let requires_biometric = kind == YieldKind::Confirmation
            || payload
                .get("human_only")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            || raw_kind.contains("mount")
            || raw_kind.contains("approval")
            || raw_kind.contains("grant");

        let field = |v: Option<&Value>| v.and_then(Value::as_str).map(str::to_string);
        let details = payload.get("details");
        let detail = match kind {
            YieldKind::Confirmation => field(details.filter(|d| d.is_string()))
                .or_else(|| Some(prompt.trim().to_string()).filter(|p| !p.is_empty())),
            YieldKind::Input => Some(prompt.trim().to_string()).filter(|p| !p.is_empty()),
        };
        let embedded_diff = field(payload.get("diff"))
            .or_else(|| field(details.and_then(|d| d.get("diff"))))
            .or_else(|| field(details.and_then(|d| d.get("evidence"))));
        let diff_preview = diff_preview
            .or(embedded_diff)
            .map(|text| truncate_preview(&text, MAX_DIFF_PREVIEW_BYTES));

        let options = payload
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();

        Self {
            review: None,
            id: id.to_string(),
            agent_path: agent_path.to_string(),
            raw_kind,
            kind,
            requires_biometric,
            title: field(payload.get("title")).unwrap_or_else(|| prompt.trim().to_string()),
            detail,
            diff_preview,
            reason: field(
                details
                    .and_then(|d| d.get("policy"))
                    .and_then(|p| p.get("reason")),
            ),
            capability: field(details.and_then(|d| d.get("capability"))),
            options,
            default_option: field(payload.get("default_option")),
            question: parse_single_question(&payload),
            has_structured_questions: payload
                .get("questions")
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty()),
        }
    }

    /// Choices presented on the Yield card, defaulting to `approve` / `reject` for confirmations.
    pub fn choices(&self) -> Vec<String> {
        if self.kind == YieldKind::Confirmation && self.options.is_empty() {
            return vec!["approve".into(), "reject".into()];
        }
        self.options.clone()
    }

    /// Quick-answer buttons for this Yield card, combining top-level choices with
    /// structured single-question options (or `true`/`false` for boolean questions).
    pub fn quick_answers(&self) -> Vec<String> {
        let top = self.choices();
        if !top.is_empty() {
            return top;
        }
        if let Some(q) = &self.question {
            if !q.options.is_empty() {
                return q.options.iter().map(|(val, _)| val.clone()).collect();
            }
            if q.kind == "boolean" {
                return vec!["true".into(), "false".into()];
            }
        }
        Vec::new()
    }

    /// Whether this Yield can be answered completely and safely from the mobile view
    /// (mirrors `apps/alan-gui`'s `PendingRequest::answerable_here()`).
    pub fn answerable_here(&self) -> bool {
        match self.kind {
            YieldKind::Confirmation => true,
            YieldKind::Input => !self.has_structured_questions || self.question.is_some(),
        }
    }

    /// Whether this Yield card accepts free-text user input.
    pub fn accepts_free_text(&self) -> bool {
        self.kind == YieldKind::Input && self.answerable_here() && self.quick_answers().is_empty()
    }

    /// Whether a specific answer option is a rejection/denial (which never expands authority).
    pub fn is_reject_choice(option: &str) -> bool {
        matches!(
            option.trim().to_ascii_lowercase().as_str(),
            "reject" | "deny" | "cancel"
        )
    }

    /// Encode the response bytes for `{agent}/requests/<id>/response`, matching Alan's TUI/GUI.
    pub fn encode_response(&self, answer: &str) -> Vec<u8> {
        match self.kind {
            YieldKind::Confirmation => serde_json::json!({ "choice": answer })
                .to_string()
                .into_bytes(),
            YieldKind::Input => match &self.question {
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

fn parse_single_question(payload: &Value) -> Option<YieldQuestion> {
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
    Some(YieldQuestion {
        id: field("id")?,
        prompt: field("prompt")
            .or_else(|| field("label"))
            .unwrap_or_default(),
        kind,
        options,
    })
}

// Optional bindings deserialize to None even when a field is missing. Only
// explicit nulls from the expected Process confirm that it has no model.
fn confirms_no_model(pid: u64, raw: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    if value.get("selected_next") != Some(&Value::Null) || value.get("active") != Some(&Value::Null)
    {
        return false;
    }
    serde_json::from_value::<UiModelSnapshot>(value).is_ok_and(|models| {
        models.known
            && models.is_valid()
            && models.process_path == format!("/proc/{pid}")
            && models.admitted.is_empty()
    })
}

/// A process can execute named work or an ad hoc delegation. Display names
/// never identify the destination of an input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleSource {
    Root,
    StreamName,
    Role,
    ProcessId,
}

impl TitleSource {
    pub(crate) fn unnamed(pid: u64) -> (Self, String) {
        (Self::ProcessId, format!("Agent #{pid}"))
    }

    fn identity(pid: u64, bytes: &[u8]) -> (Self, String) {
        #[derive(serde::Deserialize)]
        struct Identity {
            version: u32,
            stream_name: Option<String>,
            role: Option<String>,
        }

        fn label(s: &str) -> Option<&str> {
            let s = s.trim();
            (!s.is_empty() && s.chars().count() <= 128 && !s.chars().any(char::is_control))
                .then_some(s)
        }

        let Ok(Identity {
            version: 1,
            stream_name,
            role,
        }) = serde_json::from_slice(bytes)
        else {
            return Self::unnamed(pid);
        };
        if let Some(name) = stream_name.as_deref().and_then(label) {
            (Self::StreamName, name.to_owned())
        } else if let Some(role) = role.as_deref().and_then(label) {
            (Self::Role, role.to_owned())
        } else {
            Self::unnamed(pid)
        }
    }
}

/// Live AgentFS state. A named Workstream can outlive this process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkstreamSummary {
    pub pid: u64,
    pub agent_path: String,
    pub title: String,
    pub title_source: TitleSource,
    pub activity: WorkstreamActivity,
    pub external_progress: Option<String>,
    /// True only for a confirmed absence of a model on this Process.
    pub no_model: bool,
    pub delegation: Option<DelegationControl>,
    pub pending_yield_count: usize,
    pub continuity: Option<(
        alan_agent_protocol::continuity::Observation,
        Option<Vec<String>>,
    )>,
    /// Incremental stream output appended since the previous caller-held offset.
    pub new_output_delta: String,
    /// Current caller-held `io/output` byte offset.
    pub stream_offset: u64,
}

/// Authorized dispatch destination for Quick Capture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureTarget {
    pub agent_path: String,
    pub label: String,
}

/// One editorial Tape entry rendered on a Workstream's Detail view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TapeEntry {
    /// Right-aligned user bubble (Quick Dispatch or Detail reply).
    User { text: String, status: MessageStatus },
    /// Single collapsible quiet mono tool/command step summary line.
    Steps {
        id: String,
        label: String,
        items: Vec<String>,
    },
    /// Crisp editorial assistant prose directly on the canvas (no box).
    Assistant { text: String },
}

/// Append an incremental `io/output` text chunk to the Workstream's editorial [`TapeEntry`]
/// stream, coalescing contiguous chunks into the trailing [`TapeEntry::Assistant`] entry and
/// enforcing [`MAX_TAPE_BYTES_PER_AGENT`] so long-running sessions stay bounded in memory.
pub fn append_output_delta_to_tape(tape: &mut Vec<TapeEntry>, delta: &str) {
    if delta.is_empty() {
        return;
    }
    match tape.last_mut() {
        Some(TapeEntry::Assistant { text }) => text.push_str(delta),
        _ => tape.push(TapeEntry::Assistant {
            text: delta.to_string(),
        }),
    }
    enforce_tape_memory_cap(tape, MAX_TAPE_BYTES_PER_AGENT);
}

/// Compute the retained UTF-8 byte footprint of a single [`TapeEntry`].
pub fn tape_entry_bytes(entry: &TapeEntry) -> usize {
    match entry {
        TapeEntry::User { text, status } => text.len() + status.retained_bytes(),
        TapeEntry::Assistant { text } => text.len(),
        TapeEntry::Steps { id, label, items } => {
            id.len() + label.len() + items.iter().map(String::len).sum::<usize>()
        }
    }
}

/// Enforce a byte ceiling on a single agent's [`TapeEntry`] history by evicting
/// oldest entries first and trimming a single oversized entry from the front on a
/// valid UTF-8 character boundary.
pub fn enforce_tape_memory_cap(tape: &mut Vec<TapeEntry>, max_bytes: usize) {
    let mut total: usize = tape.iter().map(tape_entry_bytes).sum();
    if total <= max_bytes {
        return;
    }
    let mut drop_count = 0usize;
    while total > max_bytes && drop_count + 1 < tape.len() {
        total = total.saturating_sub(tape_entry_bytes(&tape[drop_count]));
        drop_count += 1;
    }
    if drop_count > 0 {
        tape.drain(..drop_count);
    }
    if total > max_bytes
        && let Some(only) = tape.first_mut()
    {
        match only {
            TapeEntry::User { text, status } => {
                if status.retained_bytes() > max_bytes {
                    *status = MessageStatus::Unknown;
                }
                trim_front_to_max_bytes(text, max_bytes.saturating_sub(status.retained_bytes()));
            }
            TapeEntry::Assistant { text } => {
                trim_front_to_max_bytes(text, max_bytes);
            }
            TapeEntry::Steps { id, label, items } => {
                let overhead = id.len() + label.len();
                let mut items_bytes: usize = items.iter().map(String::len).sum();
                let mut drop_items = 0usize;
                while overhead + items_bytes > max_bytes && drop_items < items.len() {
                    items_bytes = items_bytes.saturating_sub(items[drop_items].len());
                    drop_items += 1;
                }
                if drop_items > 0 {
                    items.drain(..drop_items);
                }
                if overhead + items_bytes > max_bytes
                    && let Some(last) = items.last_mut()
                {
                    trim_front_to_max_bytes(last, max_bytes.saturating_sub(overhead));
                }
            }
        }
    }
}

fn trim_front_to_max_bytes(text: &mut String, max_bytes: usize) {
    if text.len() <= max_bytes {
        return;
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text.drain(..start);
}

/// Decode a chunk from `io/output` while leaving any trailing incomplete multi-byte
/// UTF-8 sequence unconsumed so callers advance `offset` strictly past complete characters.
pub(crate) fn decode_utf8_stream_chunk(bytes: &[u8]) -> (String, usize) {
    let mut out = String::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        match std::str::from_utf8(&bytes[pos..]) {
            Ok(valid) => {
                out.push_str(valid);
                pos = bytes.len();
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if valid_len > 0 {
                    if let Ok(prefix) = std::str::from_utf8(&bytes[pos..pos + valid_len]) {
                        out.push_str(prefix);
                    }
                    pos += valid_len;
                }
                match err.error_len() {
                    Some(invalid_len) => {
                        out.push('\u{FFFD}');
                        pos += invalid_len;
                    }
                    None => {
                        // Incomplete multi-byte UTF-8 sequence at end of chunk:
                        // keep unconsumed so the next read fetches the continuation bytes.
                        break;
                    }
                }
            }
        }
    }
    (out, pos)
}

/// Complete disposable read-only snapshot projected from the remote `aP` namespace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MobileSnapshot {
    pub root_agent: Option<String>,
    pub yields: Vec<YieldCard>,
    pub workstreams: Vec<WorkstreamSummary>,
    pub capture_targets: Vec<CaptureTarget>,
}

/// The transport failed after an input might have reached the host. Keep
/// its id for matching a late receipt. Never redrive the write.
#[derive(Debug)]
pub(crate) struct UnconfirmedInput(pub String);

impl std::fmt::Display for UnconfirmedInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Delivery unconfirmed. Check the workstation before sending again.")
    }
}

/// Pure `aP` client executing reads and client-bounded writes against an attached `Shell`.
#[derive(Clone)]
pub struct MobileApClient {
    shell: Shell,
}

/// A cellular connection can be healthy even when a whole snapshot takes
/// several seconds. Bound each Shell operation, including its final clunk.
/// Prefer the deadline if the bounded stream read's own timer fires with it.
pub(crate) async fn snapshot_read<T>(read: impl Future<Output = T>) -> Result<T> {
    tokio::select! {
        biased;
        () = tokio::time::sleep(SNAPSHOT_READ_TIMEOUT) => Err(anyhow!("remote host poll timed out")),
        result = read => Ok(result),
    }
}

impl MobileApClient {
    pub fn new(shell: Shell) -> Self {
        Self { shell }
    }

    /// Read all live Workstreams, pending Yield triage cards, and Quick Capture targets.
    ///
    /// Reads each agent's `io/output` strictly from `offsets[agent_path]` onward and
    /// advances the caller-held offset so foreground lease recovery never replays prior output.
    pub async fn refresh_snapshot(
        &self,
        offsets: &mut HashMap<String, u64>,
    ) -> Result<MobileSnapshot> {
        let (root_agent, mut pids, boot) = tokio::try_join!(
            snapshot_read(self.resolve_root_agent()),
            self.discover_agent_pids(),
            snapshot_read(self.shell.cat("/proc/host/boot_id")),
        )?;
        let root_agent = root_agent.ok();
        if let Some(pid) = root_agent
            .as_deref()
            .and_then(|root| root.strip_prefix("/agent/"))
            .and_then(|s| s.parse::<u64>().ok())
        {
            pids.push(pid);
        }
        pids.sort_unstable();
        pids.dedup();

        let boot = boot
            .ok()
            .and_then(|v| String::from_utf8(v).ok())
            .unwrap_or_default();
        let mut yields = Vec::new();
        let mut workstreams = Vec::new();
        let mut capture_targets = Vec::new();

        for pid in pids {
            let agent_path = format!("/agent/{pid}");
            let is_root = root_agent.as_deref() == Some(agent_path.as_str());

            // Parallelize independent files, keeping fan-out bounded even on
            // hosts with a large number of workstreams and pending requests.
            let prev_offset = offsets.get(&agent_path).copied().unwrap_or(0);
            let (
                activity_bytes,
                delegation,
                (agent_yields, complete),
                evidence,
                (new_output_delta, next_offset),
                no_model,
                (title_source, title),
            ) = tokio::try_join!(
                self.activity_bytes(&agent_path),
                self.read_field(&agent_path, "machine/delegation"),
                self.read_pending_yields(&agent_path),
                self.read_field(&agent_path, "machine/ui/continuity"),
                self.read_stream_delta(&agent_path, prev_offset),
                // Model diagnostics are optional, even if the read times out.
                async {
                    let models = self.read_field(&agent_path, "machine/ui/models").await;
                    Ok(models.is_ok_and(|raw| confirms_no_model(pid, &raw)))
                },
                // Remote leases do not mount the local project ledger. Identity
                // is optional on older hosts and cannot block other actions.
                async {
                    if is_root {
                        return Ok((TitleSource::Root, "Alan".to_owned()));
                    }
                    let path = format!("{agent_path}/machine/identity");
                    let identity = snapshot_read(self.shell.cat(&path)).await;
                    Ok(match identity {
                        Ok(Ok(bytes)) => TitleSource::identity(pid, &bytes),
                        _ => TitleSource::unnamed(pid),
                    })
                },
            )?;
            let delegation = DelegationControl::parse(delegation.as_bytes());
            let activity = WorkstreamActivity::parse(&activity_bytes);
            let external_progress = delegation
                .filter(|d| d.action == "takeover")
                .and_then(|d| UiActivitySnapshot::external_progress(&activity_bytes, d.revision));
            let pending_yield_count = agent_yields.len();
            let continuity = alan_agent_protocol::continuity::Observation::parse(
                evidence.as_bytes(),
                boot.trim(),
                &agent_path,
            )
            .map(|o| {
                (
                    o,
                    complete.then(|| agent_yields.iter().map(|card| card.id.clone()).collect()),
                )
            });
            yields.extend(agent_yields);

            workstreams.push(WorkstreamSummary {
                pid,
                agent_path: agent_path.clone(),
                title: title.clone(),
                title_source,
                activity,
                external_progress,
                no_model,
                delegation,
                pending_yield_count,
                continuity,
                new_output_delta,
                stream_offset: next_offset,
            });
            capture_targets.push(CaptureTarget {
                agent_path,
                label: title,
            });
        }

        // A cancelled or timed-out poll must not consume only the first
        // workstream's output. Commit cursors after the last awaited read.
        for ws in &workstreams {
            offsets.insert(ws.agent_path.clone(), ws.stream_offset);
        }
        Ok(MobileSnapshot {
            root_agent,
            yields,
            workstreams,
            capture_targets,
        })
    }

    /// Commit a Yield response to `{agent}/requests/{request_id}/response`.
    pub async fn respond_yield(
        &self,
        agent_path: &str,
        request_id: &str,
        bytes: &[u8],
    ) -> Result<()> {
        ensure!(
            is_valid_request_id(request_id),
            "invalid Yield request id `{request_id}`"
        );
        let path = format!("{agent_path}/requests/{request_id}/response");
        match snapshot_read(self.shell.write(&path, bytes)).await {
            Ok(Ok(())) => Ok(()),
            _ => {
                let status = self
                    .read_field(&format!("{agent_path}/requests/{request_id}"), "status")
                    .await
                    .unwrap_or_default();
                if matches!(status.trim(), "answered" | "closed" | "cancelled") {
                    anyhow::bail!("Request already settled. Check the original decision.")
                }
                anyhow::bail!("Decision unconfirmed. Refresh before trying again.")
            }
        }
    }

    /// Send brief Guidance into a running Workstream via `InputMode::Steer`.
    pub async fn send_guidance(&self, agent_path: &str, guidance: &str) -> Result<String> {
        self.send_workstream_input(agent_path, guidance, InputMode::Steer)
            .await
    }

    /// Send a user reply or steering message into a Workstream's `io/input` with an explicit [`InputMode`].
    pub async fn send_workstream_input(
        &self,
        agent_path: &str,
        text: &str,
        mode: InputMode,
    ) -> Result<String> {
        let trimmed = text.trim();
        ensure!(!trimmed.is_empty(), "guidance text cannot be empty");
        self.write_input(
            agent_path,
            UserInputRecord::new(InputIntent::Agent, mode, trimmed),
        )
        .await
    }

    async fn write_input(&self, agent: &str, mut record: UserInputRecord) -> Result<String> {
        record.input_source = Some(InputSource::Desktop);
        let payload = record.encode_payload()?;
        let path = format!("{agent}/io/input");
        // Shell commits on clunk. Losing that reply is indistinguishable
        // from losing the request. Bound the entire write, including clunk.
        match tokio::time::timeout(Duration::from_secs(10), self.shell.write(&path, &payload)).await
        {
            Ok(Ok(())) => Ok(record.submission_id),
            Err(_) | Ok(Err(ErrorCode::Io)) => {
                Err(anyhow!(ErrorCode::Io).context(UnconfirmedInput(record.submission_id)))
            }
            Ok(Err(code)) => {
                Err(anyhow!(code).context("Not sent. Check the task and your access."))
            }
        }
    }

    /// Interrupt an active Workstream via `{agent}/machine/ctl`.
    pub async fn interrupt_workstream(&self, agent_path: &str) -> Result<()> {
        let path = format!("{agent_path}/machine/ctl");
        self.shell
            .write(&path, b"interrupt")
            .await
            .map_err(|code| anyhow!("write {path}: {code:?}"))
    }

    /// Exercise ADR-0071 Takeover on an externally delegated Workstream.
    pub async fn takeover_workstream(&self, agent_path: &str, revision: u64) -> Result<()> {
        let path = format!("{agent_path}/machine/ctl");
        let cmd = format!("takeover {revision}");
        self.shell
            .write(&path, cmd.as_bytes())
            .await
            .map_err(|code| anyhow!("write {path}: {code:?}"))
    }

    /// Exercise ADR-0071 Hand Back on a held Workstream.
    pub async fn handback_workstream(&self, agent_path: &str, revision: u64) -> Result<()> {
        let path = format!("{agent_path}/machine/ctl");
        let cmd = format!("handback {revision}");
        self.shell
            .write(&path, cmd.as_bytes())
            .await
            .map_err(|code| anyhow!("write {path}: {code:?}"))
    }

    /// Dispatch a voice or text Quick Capture task into an authorized Workstream's `io/input`.
    pub async fn dispatch_quick_capture(
        &self,
        target: &CaptureTarget,
        raw_text: &str,
    ) -> Result<String> {
        let trimmed = raw_text.trim();
        ensure!(!trimmed.is_empty(), "capture input cannot be empty");
        let (intent, body) = parse_input_prefix(trimmed);
        ensure!(!body.trim().is_empty(), "capture body cannot be empty");
        self.write_input(
            &target.agent_path,
            UserInputRecord::new(intent, InputMode::FollowUp, body.trim()),
        )
        .await
    }

    pub(crate) async fn resolve_root_agent(&self) -> Result<String> {
        let bytes = self
            .shell
            .cat(ROOT_PID_PATH)
            .await
            .map_err(|code| anyhow!("read {ROOT_PID_PATH}: {code:?}"))?;
        let pid = String::from_utf8_lossy(&bytes).trim().to_string();
        ensure!(
            !pid.is_empty() && pid.chars().all(|c| c.is_ascii_digit()),
            "root agent pid unavailable"
        );
        Ok(format!("/agent/{pid}"))
    }

    async fn discover_agent_pids(&self) -> Result<Vec<u64>> {
        let entries = snapshot_read(self.shell.ls("/agent"))
            .await?
            .map_err(|code| anyhow!("remote /agent transport error: {code:?}"))?;
        Ok(entries
            .into_iter()
            .filter_map(|name| name.parse().ok())
            .collect())
    }

    /// Read current turn state for both polling and the detail composer's final mode check.
    pub(crate) async fn read_activity(&self, agent: &str) -> Result<WorkstreamActivity> {
        Ok(WorkstreamActivity::parse(
            &self.activity_bytes(agent).await?,
        ))
    }

    async fn activity_bytes(&self, agent: &str) -> Result<Vec<u8>> {
        let path = format!("{agent}/machine/ui/activity");
        let bytes = snapshot_read(self.shell.cat(&path))
            .await?
            .unwrap_or_default();
        Ok(bytes)
    }

    // Missing optional files have an empty projection. A stalled connection
    // must still fail the poll instead of replacing the last good snapshot.
    async fn read_field(&self, base: &str, field: &str) -> Result<String> {
        let bytes = snapshot_read(self.shell.cat(&format!("{base}/{field}")))
            .await?
            .unwrap_or_default();
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn read_stream_delta(&self, agent_path: &str, offset: u64) -> Result<(String, u64)> {
        let path = format!("{agent_path}/io/output");
        let Ok(stat) = snapshot_read(self.shell.stat(&path)).await? else {
            return Ok((String::new(), offset));
        };
        if stat.length <= offset {
            return Ok((String::new(), offset));
        }
        let to_read = (stat.length - offset).min(MAX_STREAM_CHUNK_BYTES);
        let Ok(bytes) = snapshot_read(self.shell.read_range_bounded(
            &path,
            offset,
            Some(to_read),
            MAX_STREAM_CHUNK_BYTES,
            SNAPSHOT_READ_TIMEOUT,
        ))
        .await?
        else {
            return Ok((String::new(), offset));
        };
        let (text, consumed) = decode_utf8_stream_chunk(&bytes);
        Ok((text, offset.saturating_add(consumed as u64)))
    }
}

fn is_valid_request_id(request_id: &str) -> bool {
    !request_id.is_empty()
        && !request_id.contains('/')
        && !request_id.contains("..")
        && request_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn truncate_preview(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) && end > 0 {
        end -= 1;
    }
    format!("{}\n… [truncated]", &text[..end])
}

#[cfg(test)]
#[path = "ap_model_snapshot_tests.rs"]
mod snapshot_tests;

impl WorkstreamSummary {
    /// Show the same identity on Home, in machine summaries and in control receipts.
    pub(crate) fn display_title(&self, peers: &[Self]) -> String {
        if self.title_source != TitleSource::Root
            && peers
                .iter()
                .any(|other| other.pid != self.pid && other.title == self.title)
        {
            format!("#{} · {}", self.pid, self.title)
        } else {
            self.title.clone()
        }
    }
}
