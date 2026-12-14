//! Streaming event decoder over AgentFS `aP` files (`io/output`,
//! `actions/events`, `requests/events`, `machine/ui/events`).

use std::collections::{HashMap, HashSet, VecDeque};

use anyhow::{Result, bail};
use serde::Deserialize;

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

/// Live decoder over an Agent Process's `aP` event streams.
pub struct AppEventStream {
    client: ApClient,
    agent_path: String,
    output: ApTail,
    actions: ApTail,
    requests: ApTail,
    ui_events: ApTail,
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
        Ok(Self {
            client,
            agent_path,
            output,
            actions,
            requests,
            ui_events,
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
            tokio::select! {
                chunk = self.output.read(4096) => {
                    let bytes = chunk?;
                    if !bytes.is_empty() {
                        self.push_output_chunk(&bytes);
                    } else {
                        let ui = self.ui_events.read(1).await?;
                        if ui.is_empty() {
                            bail!("app event stream closed");
                        }
                        self.ui_buf.extend_from_slice(&ui);
                    }
                }
                chunk = self.actions.read(4096) => {
                    self.action_buf.extend(chunk?);
                }
                chunk = self.requests.read(4096) => {
                    self.request_buf.extend(chunk?);
                }
                chunk = self.ui_events.read(4096) => {
                    self.ui_buf.extend(chunk?);
                }
            }
        }
    }

    fn push_output_chunk(&mut self, bytes: &[u8]) {
        self.output_utf8_carry.extend_from_slice(bytes);
        let valid_len = match std::str::from_utf8(&self.output_utf8_carry) {
            Ok(_) => self.output_utf8_carry.len(),
            Err(err) => err.valid_up_to(),
        };
        if valid_len > 0 {
            let text = String::from_utf8(self.output_utf8_carry[..valid_len].to_vec())
                .expect("validated UTF-8 prefix");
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
        let status = self
            .read_trimmed(&format!("{base}/status"))
            .await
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
            capability,
            reason,
        });
    }

    async fn drain_output_to_stat_boundary(&mut self) {
        let output_path = format!("{}/io/output", self.agent_path);
        let Ok(stat) = self.client.stat(&output_path).await else {
            return;
        };
        while self.output.offset() < stat.length {
            let remaining = (stat.length - self.output.offset()).min(64 * 1024) as u32;
            match self.output.read(remaining).await {
                Ok(bytes) if !bytes.is_empty() => self.push_output_chunk(&bytes),
                _ => break,
            }
        }
    }

    async fn handle_ui_event(&mut self, raw_line: &str) {
        let Ok(event) = serde_json::from_str::<WireUiEvent>(raw_line) else {
            return;
        };
        match event {
            WireUiEvent::Thinking { snapshot } => {
                let is_idle = snapshot.state == "idle" || snapshot.state == "complete";
                if let Some(delta) = snapshot.text.strip_prefix(&self.active_thinking) {
                    if !delta.is_empty() {
                        let chunk = delta.to_string();
                        self.thinking_open = true;
                        self.active_thinking = snapshot.text;
                        self.queued.push_back(AppEvent::ThinkingDelta {
                            submission_id: self.current_submission_id.clone(),
                            chunk,
                            is_final: false,
                        });
                    }
                } else if !snapshot.text.is_empty() {
                    self.thinking_open = true;
                    self.active_thinking = snapshot.text.clone();
                    self.queued.push_back(AppEvent::ThinkingDelta {
                        submission_id: self.current_submission_id.clone(),
                        chunk: snapshot.text,
                        is_final: false,
                    });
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
                // Drain any preceding output bytes up to the current stream size boundary
                // before emitting the final text marker and TurnFinished.
                self.drain_output_to_stat_boundary().await;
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
            let get_str = |key: &str| {
                obj.get(key)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            };
            return ParsedRequestOptions {
                options,
                default_option: get_str("default_option"),
                title: get_str("title"),
                capability: get_str("capability"),
                reason: get_str("reason"),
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
mod tests {
    use super::*;
    use alan_ap::reference::MemFs;
    use std::sync::Arc;

    #[test]
    fn parse_agentfs_event_id_decodes_colon_delimited_records() {
        assert_eq!(parse_agentfs_event_id("created:a1"), Some("a1"));
        assert_eq!(parse_agentfs_event_id("a1:status"), Some("a1"));
        assert_eq!(parse_agentfs_event_id("created:r42"), Some("r42"));
        assert_eq!(parse_agentfs_event_id("r42:prompt"), Some("r42"));
        assert_eq!(parse_agentfs_event_id("   "), None);
    }

    #[tokio::test]
    async fn event_stream_drains_preceding_output_before_turn_finished() {
        let fs = Arc::new(MemFs::writable());
        let client = ApClient::new(fs);

        // Pre-populate AgentFS stream files before opening AppEventStream so both
        // io/output and machine/ui/events are readable immediately.
        let root_fid = alan_ap::Fid(100);
        for dir in [
            vec!["agent"],
            vec!["agent", "root"],
            vec!["agent", "root", "io"],
            vec!["agent", "root", "actions"],
            vec!["agent", "root", "requests"],
            vec!["agent", "root", "machine"],
            vec!["agent", "root", "machine", "ui"],
        ] {
            let (name, parent) = dir.split_last().unwrap();
            let parent_parts: Vec<String> = parent.iter().map(|s| s.to_string()).collect();
            client
                .server()
                .walk(alan_ap::Fid::ROOT, root_fid, &parent_parts)
                .await
                .unwrap();
            let new_fid = alan_ap::Fid(101);
            client
                .server()
                .create(root_fid, new_fid, name, alan_ap::FileKind::Dir)
                .await
                .unwrap();
            client.server().clunk(new_fid).await.unwrap();
            client.server().clunk(root_fid).await.unwrap();
        }

        client
            .create_and_write("/agent/root/io/output", b"hello world")
            .await
            .unwrap();
        client
            .create_and_write("/agent/root/actions/events", b"")
            .await
            .unwrap();
        client
            .create_and_write("/agent/root/requests/events", b"")
            .await
            .unwrap();
        client
            .create_and_write(
                "/agent/root/machine/ui/events",
                b"{\"type\":\"input_completed\",\"submission_ids\":[\"sub-1\"],\"status\":\"completed\"}\n",
            )
            .await
            .unwrap();

        let mut stream = AppEventStream::open(client, "/agent/root").await.unwrap();
        let mut received = Vec::new();
        for _ in 0..3 {
            received.push(stream.next_event().await.unwrap());
        }

        assert_eq!(
            received,
            vec![
                AppEvent::TextDelta {
                    submission_id: None,
                    chunk: "hello world".to_string(),
                    is_final: false,
                },
                AppEvent::TextDelta {
                    submission_id: Some("sub-1".to_string()),
                    chunk: String::new(),
                    is_final: true,
                },
                AppEvent::TurnFinished {
                    submission_id: "sub-1".to_string(),
                    status: "completed".to_string(),
                    error: None,
                },
            ]
        );
    }

    #[tokio::test]
    async fn event_stream_decodes_action_result_json_and_updates_pending_requests() {
        let fs = Arc::new(MemFs::writable());
        let client = ApClient::new(fs);
        let root_fid = alan_ap::Fid(200);
        for dir in [
            vec!["agent"],
            vec!["agent", "root"],
            vec!["agent", "root", "io"],
            vec!["agent", "root", "actions"],
            vec!["agent", "root", "actions", "a1"],
            vec!["agent", "root", "requests"],
            vec!["agent", "root", "requests", "r1"],
            vec!["agent", "root", "machine"],
            vec!["agent", "root", "machine", "ui"],
        ] {
            let (name, parent) = dir.split_last().unwrap();
            let parent_parts: Vec<String> = parent.iter().map(|s| s.to_string()).collect();
            client
                .server()
                .walk(alan_ap::Fid::ROOT, root_fid, &parent_parts)
                .await
                .unwrap();
            let new_fid = alan_ap::Fid(201);
            client
                .server()
                .create(root_fid, new_fid, name, alan_ap::FileKind::Dir)
                .await
                .unwrap();
            client.server().clunk(new_fid).await.unwrap();
            client.server().clunk(root_fid).await.unwrap();
        }

        client
            .create_and_write("/agent/root/io/output", b"")
            .await
            .unwrap();
        client
            .create_and_write("/agent/root/actions/events", b"")
            .await
            .unwrap();
        client
            .create_and_write("/agent/root/requests/events", b"")
            .await
            .unwrap();
        client
            .create_and_write("/agent/root/machine/ui/events", b"")
            .await
            .unwrap();

        let mut stream = AppEventStream::open(client.clone(), "/agent/root")
            .await
            .unwrap();

        // Action with AgentFS JSON `result` document (`title` + `result_preview`).
        client
            .create_and_write("/agent/root/actions/a1/name", b"bash")
            .await
            .unwrap();
        client
            .create_and_write("/agent/root/actions/a1/status", b"running")
            .await
            .unwrap();
        client
            .create_and_write(
                "/agent/root/actions/a1/result",
                br#"{"title":"Run tests","result_preview":"running 3 tests..."}"#,
            )
            .await
            .unwrap();
        stream.handle_action_event("created:a1").await;
        assert_eq!(
            stream.queued.pop_front(),
            Some(AppEvent::ToolStarted {
                call_id: "a1".to_string(),
                name: "bash".to_string(),
                title: "Run tests".to_string(),
            })
        );
        assert_eq!(
            stream.queued.pop_front(),
            Some(AppEvent::ToolProgress {
                call_id: "a1".to_string(),
                preview: "running 3 tests...".to_string(),
            })
        );

        // Request creation before metadata exists must not lock out subsequent updates.
        stream.handle_request_event("created:r1").await;
        assert!(stream.queued.is_empty());

        client
            .create_and_write("/agent/root/requests/r1/kind", b"confirmation")
            .await
            .unwrap();
        client
            .create_and_write("/agent/root/requests/r1/prompt", b"Approve merge?")
            .await
            .unwrap();
        client
            .create_and_write(
                "/agent/root/requests/r1/options",
                br#"{"options":["approve","deny"],"default_option":"approve","capability":"git.merge","reason":"merge PR"}"#,
            )
            .await
            .unwrap();
        stream.handle_request_event("r1:options").await;
        assert_eq!(
            stream.queued.pop_front(),
            Some(AppEvent::PendingRequest {
                request_id: "r1".to_string(),
                kind: "confirmation".to_string(),
                title: None,
                prompt: "Approve merge?".to_string(),
                options: vec!["approve".to_string(), "deny".to_string()],
                default_option: Some("approve".to_string()),
                capability: Some("git.merge".to_string()),
                reason: Some("merge PR".to_string()),
            })
        );

        // AgentFS marks responded requests as `answered` (and closed as `closed`).
        client
            .create_and_write("/agent/root/requests/r1/status", b"answered")
            .await
            .unwrap();
        stream.handle_request_event("r1:status").await;
        assert_eq!(
            stream.queued.pop_front(),
            Some(AppEvent::YieldResolved {
                request_id: "r1".to_string(),
                status: "answered".to_string(),
            })
        );
        assert!(is_terminal_request_status("closed"));
    }
}
