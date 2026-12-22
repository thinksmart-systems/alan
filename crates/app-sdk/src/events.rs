//! Streaming event decoder over AgentFS `aP` files (`io/output`,
//! `actions/events`, `requests/events`, `machine/ui/events`).

use std::collections::{HashMap, HashSet, VecDeque};

use anyhow::{Result, bail};
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::ap_client::{ApClient, ApTail};

/// Structured runtime events streamed from an Agent Process over `aP`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEvent {
    /// Assistant output text chunk (`is_final: false`), followed by a terminal
    /// `is_final: true` marker once a turn completes.
    TextDelta {
        submission_id: Option<String>,
        chunk: String,
        is_final: bool,
    },
    /// Incremental assistant reasoning chunk.
    ThinkingDelta {
        submission_id: Option<String>,
        chunk: String,
        is_final: bool,
    },
    /// A tool execution action started under `actions/<id>`.
    ToolStarted {
        call_id: String,
        name: String,
        title: String,
    },
    /// Live preview update for a running tool action.
    ToolProgress { call_id: String, preview: String },
    /// Terminal state for a tool action (`completed`, `failed`, `rejected`, etc.).
    ToolFinished {
        call_id: String,
        name: String,
        status: String,
        preview: Option<String>,
    },
    /// A pending yield request under `requests/<request_id>`.
    PendingRequest {
        request_id: String,
        kind: String,
        title: Option<String>,
        prompt: String,
        options: Vec<String>,
        default_option: Option<String>,
        questions: Option<Vec<serde_json::Value>>,
        capability: Option<String>,
        reason: Option<String>,
    },
    /// A tracked request under `requests/<request_id>` reached a terminal status.
    YieldResolved { request_id: String, status: String },
    /// Engine error notification.
    Error { message: String, recoverable: bool },
    /// End of one submission (`completed`, `failed`, `cancelled`).
    TurnFinished {
        submission_id: String,
        status: String,
        error: Option<String>,
    },
    /// Engine settled into quiescent `Idle` state with no queued or blocking work.
    AgentSettled {
        quiesced: bool,
        active_children: usize,
        pending_requests: usize,
    },
    /// Correlated result for a `ctl-v1` command written to `machine/ctl`.
    ControlResult {
        id: String,
        command: String,
        ok: bool,
        detail: Option<String>,
    },
}

#[derive(Debug, Default)]
struct ActionTrack {
    name: String,
    started: bool,
    finished: bool,
    last_preview: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingRequestSnapshot {
    kind: String,
    title: Option<String>,
    prompt: String,
    options: Vec<String>,
    default_option: Option<String>,
    questions: Option<Vec<serde_json::Value>>,
    capability: Option<String>,
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ActionResultDocument {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    result_preview: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireUiEvent {
    InputCompleted {
        submission_ids: Vec<String>,
        status: String,
        #[serde(default)]
        error: Option<String>,
    },
    Thinking {
        snapshot: WireThinkingSnapshot,
    },
    Error {
        message: String,
        recoverable: bool,
    },
    AgentSettled {
        quiesced: bool,
        #[serde(default)]
        active_children: usize,
        #[serde(default)]
        pending_requests: usize,
    },
    ControlResult {
        id: String,
        command: String,
        ok: bool,
        #[serde(default)]
        detail: Option<String>,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
struct WireThinkingSnapshot {
    #[serde(default)]
    state: String,
    #[serde(default)]
    text: String,
}

#[derive(Debug, Deserialize)]
struct WireQueueSnapshot {
    #[serde(default)]
    active_submission_ids: Vec<String>,
}

#[derive(Debug)]
enum StreamMsg {
    Output(Vec<u8>),
    Actions(Vec<u8>),
    Requests(Vec<u8>),
    UiEvents(Vec<u8>),
    OutputClosed,
    ActionsClosed,
    RequestsClosed,
    UiClosed,
    Err(String),
}

/// Live decoder over an Agent Process's `aP` event streams.
///
/// Uses one dedicated background reader task per stream so `aP` reads are never
/// cancelled and re-issued mid-flight across iterations.
pub struct AppEventStream {
    client: ApClient,
    agent_path: String,
    rx: mpsc::Receiver<StreamMsg>,
    readers: Vec<JoinHandle<()>>,
    output_bytes_received: u64,
    actions_bytes_received: u64,
    requests_bytes_received: u64,
    output_closed: bool,
    actions_closed: bool,
    requests_closed: bool,
    ui_closed: bool,
    output_utf8_carry: Vec<u8>,
    action_buf: Vec<u8>,
    request_buf: Vec<u8>,
    ui_buf: Vec<u8>,
    queued: VecDeque<AppEvent>,
    current_submission_id: Option<String>,
    active_thinking: String,
    thinking_open: bool,
    actions_state: HashMap<String, ActionTrack>,
    emitted_requests: HashMap<String, PendingRequestSnapshot>,
    resolved_requests: HashSet<String>,
}

impl Drop for AppEventStream {
    fn drop(&mut self) {
        for handle in self.readers.drain(..) {
            handle.abort();
        }
    }
}

fn spawn_stream_reader(
    mut tail: ApTail,
    tx: mpsc::Sender<StreamMsg>,
    on_chunk: fn(Vec<u8>) -> StreamMsg,
    on_eof: Option<StreamMsg>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match tail.read(4096).await {
                Ok(bytes) if bytes.is_empty() => {
                    if let Some(eof_msg) = on_eof {
                        let _ = tx.send(eof_msg).await;
                    }
                    break;
                }
                Ok(bytes) => {
                    if tx.send(on_chunk(bytes)).await.is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = tx.send(StreamMsg::Err(err.to_string())).await;
                    break;
                }
            }
        }
        tail.close().await;
    })
}

impl AppEventStream {
    /// Open a streaming event decoder targeting `agent_path` (e.g. `/agent/root`).
    pub async fn open(client: ApClient, agent_path: impl Into<String>) -> Result<Self> {
        let agent_path = agent_path.into();
        let output = client.tail(&format!("{agent_path}/io/output")).await?;
        let actions = client.tail(&format!("{agent_path}/actions/events")).await?;
        let requests = client
            .tail(&format!("{agent_path}/requests/events"))
            .await?;
        let ui_events = client
            .tail(&format!("{agent_path}/machine/ui/events"))
            .await?;

        let (tx, rx) = mpsc::channel(64);
        let readers = vec![
            spawn_stream_reader(
                output,
                tx.clone(),
                StreamMsg::Output,
                Some(StreamMsg::OutputClosed),
            ),
            spawn_stream_reader(
                actions,
                tx.clone(),
                StreamMsg::Actions,
                Some(StreamMsg::ActionsClosed),
            ),
            spawn_stream_reader(
                requests,
                tx.clone(),
                StreamMsg::Requests,
                Some(StreamMsg::RequestsClosed),
            ),
            spawn_stream_reader(
                ui_events,
                tx,
                StreamMsg::UiEvents,
                Some(StreamMsg::UiClosed),
            ),
        ];

        Ok(Self {
            client,
            agent_path,
            rx,
            readers,
            output_bytes_received: 0,
            actions_bytes_received: 0,
            requests_bytes_received: 0,
            output_closed: false,
            actions_closed: false,
            requests_closed: false,
            ui_closed: false,
            output_utf8_carry: Vec::new(),
            action_buf: Vec::new(),
            request_buf: Vec::new(),
            ui_buf: Vec::new(),
            queued: VecDeque::new(),
            current_submission_id: None,
            active_thinking: String::new(),
            thinking_open: false,
            actions_state: HashMap::new(),
            emitted_requests: HashMap::new(),
            resolved_requests: HashSet::new(),
        })
    }

    /// Read the next [`AppEvent`] in causal order.
    pub async fn next_event(&mut self) -> Result<AppEvent> {
        loop {
            if let Some(event) = self.queued.pop_front() {
                return Ok(event);
            }
            self.process_buffered().await?;
            if let Some(event) = self.queued.pop_front() {
                return Ok(event);
            }
            match self.rx.recv().await {
                Some(msg) => self.ingest_stream_msg(msg).await?,
                None => bail!("app event stream closed"),
            }
            if self.output_closed && self.ui_closed && self.ui_buf.is_empty() {
                self.process_buffered().await?;
                if let Some(event) = self.queued.pop_front() {
                    return Ok(event);
                }
                bail!("app event stream closed");
            }
        }
    }

    async fn resolve_active_submission_id(&mut self) {
        if self.current_submission_id.is_some() {
            return;
        }
        let queue_path = format!("{}/machine/ui/queue", self.agent_path);
        if let Some(raw) = self.read_trimmed(&queue_path).await
            && let Ok(queue) = serde_json::from_str::<WireQueueSnapshot>(&raw)
            && let Some(active) = queue.active_submission_ids.into_iter().next()
        {
            self.current_submission_id = Some(active);
        }
    }

    async fn ingest_stream_msg(&mut self, msg: StreamMsg) -> Result<()> {
        match msg {
            StreamMsg::Output(bytes) => {
                self.output_bytes_received += bytes.len() as u64;
                self.resolve_active_submission_id().await;
                self.push_output_chunk(&bytes);
            }
            StreamMsg::Actions(bytes) => {
                self.actions_bytes_received += bytes.len() as u64;
                self.action_buf.extend_from_slice(&bytes);
            }
            StreamMsg::Requests(bytes) => {
                self.requests_bytes_received += bytes.len() as u64;
                self.request_buf.extend_from_slice(&bytes);
            }
            StreamMsg::UiEvents(bytes) => self.ui_buf.extend_from_slice(&bytes),
            StreamMsg::OutputClosed => self.output_closed = true,
            StreamMsg::ActionsClosed => self.actions_closed = true,
            StreamMsg::RequestsClosed => self.requests_closed = true,
            StreamMsg::UiClosed => self.ui_closed = true,
            StreamMsg::Err(message) => bail!("app event stream error: {message}"),
        }
        Ok(())
    }

    fn push_output_chunk(&mut self, bytes: &[u8]) {
        self.output_utf8_carry.extend_from_slice(bytes);
        let valid_len = match std::str::from_utf8(&self.output_utf8_carry) {
            Ok(_) => self.output_utf8_carry.len(),
            Err(err) => err.valid_up_to(),
        };
        if valid_len > 0 {
            let text = String::from_utf8_lossy(&self.output_utf8_carry[..valid_len]).into_owned();
            self.output_utf8_carry.drain(..valid_len);
            if !text.is_empty() {
                self.queued.push_back(AppEvent::TextDelta {
                    submission_id: self.current_submission_id.clone(),
                    chunk: text,
                    is_final: false,
                });
            }
        }
    }

    async fn process_buffered(&mut self) -> Result<()> {
        while let Some(line) = next_line(&mut self.action_buf) {
            self.handle_action_event(&line).await;
        }
        while let Some(line) = next_line(&mut self.request_buf) {
            self.handle_request_event(&line).await;
        }
        while let Some(line) = next_line(&mut self.ui_buf) {
            self.handle_ui_event(&line).await;
        }
        Ok(())
    }

    async fn handle_action_event(&mut self, raw_line: &str) {
        let Some(call_id) = parse_agentfs_event_id(raw_line) else {
            return;
        };
        let base = format!("{}/actions/{call_id}", self.agent_path);
        // Read `status` before `result`/`output` so any observed terminal status
        // reads the final result published prior to that status transition.
        let status = self
            .read_trimmed(&format!("{base}/status"))
            .await
            .unwrap_or_default();
        let name = self
            .read_trimmed(&format!("{base}/name"))
            .await
            .unwrap_or_default();
        let result_doc = self
            .read_trimmed(&format!("{base}/result"))
            .await
            .and_then(|raw| serde_json::from_str::<ActionResultDocument>(&raw).ok());
        let title = result_doc
            .as_ref()
            .and_then(|doc| doc.title.clone())
            .filter(|t| !t.trim().is_empty())
            .or_else(|| {
                if name.is_empty() {
                    None
                } else {
                    Some(name.clone())
                }
            })
            .unwrap_or_default();
        let preview = match result_doc
            .as_ref()
            .and_then(|doc| doc.result_preview.clone())
            .filter(|p| !p.trim().is_empty())
        {
            Some(p) => Some(p),
            None => self.read_trimmed(&format!("{base}/output")).await,
        };

        let entry = self.actions_state.entry(call_id.to_string()).or_default();
        if !name.is_empty() {
            entry.name = name;
        }
        if !entry.started {
            if entry.name.is_empty() && !is_terminal_action_status(&status) {
                return;
            }
            entry.started = true;
            self.queued.push_back(AppEvent::ToolStarted {
                call_id: call_id.to_string(),
                name: entry.name.clone(),
                title,
            });
        }
        if let Some(p) = preview.as_ref()
            && entry.last_preview.as_deref() != Some(p.as_str())
        {
            entry.last_preview = Some(p.clone());
            if !is_terminal_action_status(&status) {
                self.queued.push_back(AppEvent::ToolProgress {
                    call_id: call_id.to_string(),
                    preview: p.clone(),
                });
            }
        }
        if is_terminal_action_status(&status) && !entry.finished {
            entry.finished = true;
            self.queued.push_back(AppEvent::ToolFinished {
                call_id: call_id.to_string(),
                name: entry.name.clone(),
                status,
                preview,
            });
        }
    }

    async fn handle_request_event(&mut self, raw_line: &str) {
        let Some(request_id) = parse_agentfs_event_id(raw_line) else {
            return;
        };
        let base = format!("{}/requests/{request_id}", self.agent_path);
        let status = self
            .read_trimmed(&format!("{base}/status"))
            .await
            .unwrap_or_default();

        if is_terminal_request_status(&status) {
            self.emitted_requests.remove(request_id);
            if self.resolved_requests.insert(request_id.to_string()) {
                self.queued.push_back(AppEvent::YieldResolved {
                    request_id: request_id.to_string(),
                    status,
                });
            }
            return;
        }

        let kind = self.read_trimmed(&format!("{base}/kind")).await;
        let title = self.read_trimmed(&format!("{base}/title")).await;
        let prompt = self
            .read_trimmed(&format!("{base}/prompt"))
            .await
            .unwrap_or_default();
        // Wait until the producer writes at least `kind` or `prompt` after `created:rN`.
        let Some(kind) = kind.or_else(|| {
            if prompt.is_empty() {
                None
            } else {
                Some("unknown".to_string())
            }
        }) else {
            return;
        };
        let raw_options = self.read_trimmed(&format!("{base}/options")).await;
        let parsed = parse_request_options_envelope(raw_options.as_deref());
        let title = title.or(parsed.title);
        let options = parsed.options;
        let questions = parsed.questions;
        let default_option = self
            .read_trimmed(&format!("{base}/default_option"))
            .await
            .or(parsed.default_option);
        let capability = self
            .read_trimmed(&format!("{base}/capability"))
            .await
            .or(parsed.capability);
        let reason = self
            .read_trimmed(&format!("{base}/reason"))
            .await
            .or(parsed.reason);

        let snapshot = PendingRequestSnapshot {
            kind: kind.clone(),
            title: title.clone(),
            prompt: prompt.clone(),
            options: options.clone(),
            default_option: default_option.clone(),
            questions: questions.clone(),
            capability: capability.clone(),
            reason: reason.clone(),
        };
        if self.emitted_requests.get(request_id) == Some(&snapshot) {
            return;
        }
        self.emitted_requests
            .insert(request_id.to_string(), snapshot);

        self.queued.push_back(AppEvent::PendingRequest {
            request_id: request_id.to_string(),
            kind,
            title,
            prompt,
            options,
            default_option,
            questions,
            capability,
            reason,
        });
    }

    async fn drain_streams_before_turn_finished(&mut self) {
        let output_target = self
            .client
            .stat(&format!("{}/io/output", self.agent_path))
            .await
            .map(|s| s.length)
            .unwrap_or(0);
        let actions_target = self
            .client
            .stat(&format!("{}/actions/events", self.agent_path))
            .await
            .map(|s| s.length)
            .unwrap_or(0);
        let requests_target = self
            .client
            .stat(&format!("{}/requests/events", self.agent_path))
            .await
            .map(|s| s.length)
            .unwrap_or(0);

        while (!self.output_closed && self.output_bytes_received < output_target)
            || (!self.actions_closed && self.actions_bytes_received < actions_target)
            || (!self.requests_closed && self.requests_bytes_received < requests_target)
        {
            match self.rx.recv().await {
                Some(msg) => {
                    if self.ingest_stream_msg(msg).await.is_err() {
                        break;
                    }
                }
                None => break,
            }
        }
        while let Some(line) = next_line(&mut self.action_buf) {
            self.handle_action_event(&line).await;
        }
        while let Some(line) = next_line(&mut self.request_buf) {
            self.handle_request_event(&line).await;
        }
    }

    async fn handle_ui_event(&mut self, raw_line: &str) {
        let Ok(event) = serde_json::from_str::<WireUiEvent>(raw_line) else {
            return;
        };
        match event {
            WireUiEvent::Thinking { snapshot } => {
                self.resolve_active_submission_id().await;
                let is_idle = snapshot.state == "idle" || snapshot.state == "complete";
                let delta = thinking_delta(&self.active_thinking, &snapshot.text);
                if !delta.is_empty() {
                    self.thinking_open = true;
                    self.queued.push_back(AppEvent::ThinkingDelta {
                        submission_id: self.current_submission_id.clone(),
                        chunk: delta,
                        is_final: false,
                    });
                }
                if !snapshot.text.is_empty() {
                    self.active_thinking = snapshot.text;
                }
                if is_idle && self.thinking_open {
                    self.thinking_open = false;
                    self.active_thinking.clear();
                    self.queued.push_back(AppEvent::ThinkingDelta {
                        submission_id: self.current_submission_id.clone(),
                        chunk: String::new(),
                        is_final: true,
                    });
                }
            }
            WireUiEvent::Error {
                message,
                recoverable,
            } => {
                self.queued.push_back(AppEvent::Error {
                    message,
                    recoverable,
                });
            }
            WireUiEvent::InputCompleted {
                submission_ids,
                status,
                error,
            } => {
                // Drain any preceding output, action, and request updates up to their
                // current stream boundaries before emitting final text and TurnFinished.
                self.drain_streams_before_turn_finished().await;
                if self.thinking_open {
                    self.thinking_open = false;
                    self.active_thinking.clear();
                    self.queued.push_back(AppEvent::ThinkingDelta {
                        submission_id: self.current_submission_id.clone(),
                        chunk: String::new(),
                        is_final: true,
                    });
                }
                for submission_id in submission_ids {
                    self.current_submission_id = Some(submission_id.clone());
                    self.queued.push_back(AppEvent::TextDelta {
                        submission_id: Some(submission_id.clone()),
                        chunk: String::new(),
                        is_final: true,
                    });
                    self.queued.push_back(AppEvent::TurnFinished {
                        submission_id,
                        status: status.clone(),
                        error: error.clone(),
                    });
                }
                self.current_submission_id = None;
            }
            WireUiEvent::AgentSettled {
                quiesced,
                active_children,
                pending_requests,
            } => {
                self.queued.push_back(AppEvent::AgentSettled {
                    quiesced,
                    active_children,
                    pending_requests,
                });
            }
            WireUiEvent::ControlResult {
                id,
                command,
                ok,
                detail,
            } => {
                self.queued.push_back(AppEvent::ControlResult {
                    id,
                    command,
                    ok,
                    detail,
                });
            }
            WireUiEvent::Other => {}
        }
    }

    async fn read_trimmed(&self, path: &str) -> Option<String> {
        let bytes = self.client.read_file(path).await.ok()?;
        let text = String::from_utf8(bytes).ok()?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

fn parse_agentfs_event_id(raw_line: &str) -> Option<&str> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let id = if let Some(rest) = trimmed.strip_prefix("created:") {
        rest.trim()
    } else if let Some((id, _field)) = trimmed.split_once(':') {
        id.trim()
    } else {
        trimmed.split_whitespace().next()?
    };
    if id.is_empty() { None } else { Some(id) }
}

fn next_line(buf: &mut Vec<u8>) -> Option<String> {
    let pos = buf.iter().position(|&b| b == b'\n')?;
    let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
    let line = String::from_utf8_lossy(&line_bytes[..pos]).to_string();
    Some(line)
}

fn is_terminal_action_status(status: &str) -> bool {
    matches!(
        status,
        "completed" | "failed" | "rejected" | "cancelled" | "error"
    )
}

#[derive(Default)]
struct ParsedRequestOptions {
    options: Vec<String>,
    default_option: Option<String>,
    questions: Option<Vec<serde_json::Value>>,
    title: Option<String>,
    capability: Option<String>,
    reason: Option<String>,
}

fn parse_request_options_envelope(raw: Option<&str>) -> ParsedRequestOptions {
    let Some(raw) = raw else {
        return ParsedRequestOptions::default();
    };
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) {
        if let Some(obj) = value.as_object() {
            let options = obj
                .get("options")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| item.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let questions = obj
                .get("questions")
                .and_then(|v| v.as_array())
                .filter(|arr| !arr.is_empty())
                .cloned();
            let get_str = |map: &serde_json::Map<String, serde_json::Value>, key: &str| {
                map.get(key)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            };
            let details = obj.get("details").and_then(|v| v.as_object());
            let smart_approval = details
                .and_then(|d| d.get("smart_approval"))
                .and_then(|v| v.as_object());
            let capability = get_str(obj, "capability")
                .or_else(|| details.and_then(|d| get_str(d, "capability")));
            let reason = get_str(obj, "reason")
                .or_else(|| smart_approval.and_then(|s| get_str(s, "reason")))
                .or_else(|| details.and_then(|d| get_str(d, "reason")))
                .or_else(|| details.and_then(|d| get_str(d, "policy_reason")));
            return ParsedRequestOptions {
                options,
                default_option: get_str(obj, "default_option"),
                questions,
                title: get_str(obj, "title"),
                capability,
                reason,
            };
        }
        if let Some(arr) = value.as_array() {
            return ParsedRequestOptions {
                options: arr
                    .iter()
                    .filter_map(|item| item.as_str().map(ToString::to_string))
                    .collect(),
                ..ParsedRequestOptions::default()
            };
        }
    }
    ParsedRequestOptions {
        options: raw
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(ToString::to_string)
            .collect(),
        ..ParsedRequestOptions::default()
    }
}

fn thinking_delta(previous: &str, current: &str) -> String {
    if let Some(suffix) = current.strip_prefix(previous) {
        return suffix.to_string();
    }
    if previous.is_empty() {
        return current.to_string();
    }
    if let Some(pos) = current.rfind(previous) {
        return current[pos + previous.len()..].to_string();
    }
    // Streaming snapshots keep a trailing 2 KiB window; align overlap when the head shifts.
    for (idx, _) in current.char_indices().rev() {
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

fn is_terminal_request_status(status: &str) -> bool {
    matches!(
        status,
        "answered"
            | "closed"
            | "approved"
            | "denied"
            | "rejected"
            | "cancelled"
            | "expired"
            | "resolved"
            | "completed"
    )
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
