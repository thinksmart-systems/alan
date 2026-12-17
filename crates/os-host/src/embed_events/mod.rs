mod helpers;

use std::collections::{HashMap, HashSet, VecDeque};

use alan_agent_protocol::{
    UiActivityState, UiEvent, UiInputStatus, UiQueueSnapshot, UiThinkingState, UiUsageSnapshot,
};
use alan_shell::{Shell, Tail};
use anyhow::{Context, Result, bail};

use helpers::{
    ActionTrack, TapeAssistantTurn, TapeMessage, is_terminal_request_status, next_line,
    parse_request_options, take_valid_utf8_prefix, thinking_delta, ui_buf_has_input_completed,
    ui_buf_next_is_non_terminal,
};

/// Structured runtime events streamed from an Agent Process namespace tree.
///
/// Streams opened via [`crate::embed::RootAgentClient::event_stream`] or [`EmbedEventStream::open`]
/// tail:
/// - `io/output` for live incremental [`Self::TextDelta`] chunks (`is_final: false`),
/// - `actions/events` & `actions/<id>/*` for [`Self::ToolStarted`], [`Self::ToolProgress`],
///   and [`Self::ToolFinished`],
/// - `requests/events` & `requests/<id>/*` for rich [`Self::PendingRequest`] and
///   [`Self::YieldResolved`] metadata, and
/// - `machine/ui/events`, `machine/ui/queue`, `machine/ui/usage`, and `machine/tape` for
///   [`Self::ThinkingDelta`], [`Self::Usage`], [`Self::Error`], [`Self::TurnFinished`],
///   [`Self::AgentSettled`], and [`Self::ControlResult`].
///
/// Completion order per submission: once generation completes and any trailing bytes/events
/// have flushed, the stream emits a final [`Self::TextDelta`] with `is_final: true` (and empty
/// `chunk`), optionally followed by [`Self::Usage`], and concludes with [`Self::TurnFinished`].
#[derive(Debug, Clone, PartialEq)]
pub enum EmbedEvent {
    /// Assistant output text chunk (`is_final: false`), followed by a terminal `is_final: true`
    /// marker once the turn completes.
    TextDelta {
        submission_id: Option<String>,
        chunk: String,
        is_final: bool,
    },
    /// Incremental assistant reasoning chunk (`is_final: false`), followed by a terminal
    /// `is_final: true` marker when the reasoning block completes or goes idle.
    ThinkingDelta {
        submission_id: Option<String>,
        chunk: String,
        is_final: bool,
    },
    /// A tool execution action started under `actions/<id>`.
    ToolStarted {
        action_path: String,
        submission_id: Option<String>,
        call_id: String,
        name: String,
        title: String,
    },
    /// Live preview progress update for a running streaming tool action.
    ToolProgress { call_id: String, preview: String },
    /// Terminal state for a tool action (`completed`, `failed`, `rejected`, etc.).
    ToolFinished {
        submission_id: Option<String>,
        call_id: String,
        name: String,
        status: String,
        preview: Option<String>,
        action_path: String,
        preview_truncated: Option<bool>,
        exit_code: Option<i64>,
        presentation_truncated: Option<bool>,
    },
    /// A pending yield request under `requests/<request_id>` with decoded metadata.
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
        presentation: Option<serde_json::Value>,
    },
    /// A previously tracked request under `requests/<request_id>` reached a terminal status.
    YieldResolved { request_id: String, status: String },
    /// Usage snapshot captured at turn completion from `machine/ui/usage`.
    Usage {
        submission_id: Option<String>,
        usage: UiUsageSnapshot,
    },
    /// A `UiEvent::Error` notification.
    Error { message: String, recoverable: bool },
    /// End of one submission, from `UiEvent::InputCompleted`, in listed order.
    TurnFinished {
        submission_id: String,
        status: UiInputStatus,
        /// Error string from that `InputCompleted`, when the engine set one.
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

/// Live decoder over `io/output`, `actions/events`, `requests/events`, `machine/ui/events`, and `machine/tape`.
///
/// One stream stays valid across turns. Open it once, before the first
/// `submit_text`, and keep calling [`Self::next_event`] after each
/// [`EmbedEvent::TurnFinished`].
pub struct EmbedEventStream {
    shell: Shell,
    agent_path: String,
    output: Tail,
    actions: Tail,
    requests: Tail,
    ui_events: Tail,
    tape: Tail,
    output_utf8_carry: Vec<u8>,
    pending_output_bytes: Vec<u8>,
    action_buf: Vec<u8>,
    request_buf: Vec<u8>,
    ui_buf: Vec<u8>,
    tape_buf: Vec<u8>,
    queued: VecDeque<EmbedEvent>,
    tape_assistant_turns: VecDeque<TapeAssistantTurn>,
    current_submission_id: Option<String>,
    emitted_output_bytes_in_turn: usize,
    active_thinking: String,
    thinking_open: bool,
    actions_state: HashMap<String, ActionTrack>,
    open_requests: VecDeque<String>,
    emitted_requests: HashSet<String>,
    resolved_requests: HashSet<String>,
}

impl EmbedEventStream {
    /// Open a structured event stream over `shell` targeting `agent_path` (e.g. `/agent/root`).
    pub async fn open(shell: Shell, agent_path: String) -> Result<Self> {
        let output = shell
            .tail(&format!("{agent_path}/io/output"))
            .await
            .map_err(|code| anyhow::anyhow!("tail io/output: {code}"))?;
        let actions = shell
            .tail(&format!("{agent_path}/actions/events"))
            .await
            .map_err(|code| anyhow::anyhow!("tail actions/events: {code}"))?;
        let requests = shell
            .tail(&format!("{agent_path}/requests/events"))
            .await
            .map_err(|code| anyhow::anyhow!("tail requests/events: {code}"))?;
        let ui_events = shell
            .tail(&format!("{agent_path}/machine/ui/events"))
            .await
            .map_err(|code| anyhow::anyhow!("tail machine/ui/events: {code}"))?;
        let tape = shell
            .tail(&format!("{agent_path}/machine/tape"))
            .await
            .map_err(|code| anyhow::anyhow!("tail machine/tape: {code}"))?;
        Ok(Self {
            shell,
            agent_path,
            output,
            actions,
            requests,
            ui_events,
            tape,
            output_utf8_carry: Vec::new(),
            pending_output_bytes: Vec::new(),
            action_buf: Vec::new(),
            request_buf: Vec::new(),
            ui_buf: Vec::new(),
            tape_buf: Vec::new(),
            queued: VecDeque::new(),
            tape_assistant_turns: VecDeque::new(),
            current_submission_id: None,
            emitted_output_bytes_in_turn: 0,
            active_thinking: String::new(),
            thinking_open: false,
            actions_state: HashMap::new(),
            open_requests: VecDeque::new(),
            emitted_requests: HashSet::new(),
            resolved_requests: HashSet::new(),
        })
    }

    /// Read the next [`EmbedEvent`] in causal order.
    pub async fn next_event(&mut self) -> Result<EmbedEvent> {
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
                    let bytes = chunk.map_err(|code| anyhow::anyhow!("read embedded io/output: {code}"))?;
                    if !bytes.is_empty() {
                        self.push_output_chunk(&bytes);
                    } else if self.streams_drained().await? {
                        bail!("embedded event stream closed");
                    }
                }
                chunk = self.actions.read(4096) => {
                    let bytes = chunk.map_err(|code| anyhow::anyhow!("read embedded actions/events: {code}"))?;
                    self.action_buf.extend(bytes);
                }
                chunk = self.requests.read(4096) => {
                    let bytes = chunk.map_err(|code| anyhow::anyhow!("read embedded requests/events: {code}"))?;
                    self.request_buf.extend(bytes);
                }
                chunk = self.ui_events.read(4096) => {
                    let bytes = chunk.map_err(|code| anyhow::anyhow!("read embedded ui/events: {code}"))?;
                    self.ui_buf.extend(bytes);
                }
                chunk = self.tape.read(4096) => {
                    let bytes = chunk.map_err(|code| anyhow::anyhow!("read embedded tape: {code}"))?;
                    self.tape_buf.extend(bytes);
                }
            }
        }
    }

    async fn streams_drained(&mut self) -> Result<bool> {
        let ui = self
            .ui_events
            .read(1)
            .await
            .map_err(|code| anyhow::anyhow!("read embedded ui/events: {code}"))?;
        if !ui.is_empty() {
            self.ui_buf.extend(ui);
            return Ok(false);
        }
        Ok(true)
    }

    fn push_output_chunk(&mut self, bytes: &[u8]) {
        self.output_utf8_carry.extend_from_slice(bytes);
        let valid_len = match std::str::from_utf8(&self.output_utf8_carry) {
            Ok(_) => self.output_utf8_carry.len(),
            Err(err) => err.valid_up_to(),
        };
        if valid_len > 0 {
            self.pending_output_bytes
                .extend_from_slice(&self.output_utf8_carry[..valid_len]);
            self.output_utf8_carry.drain(..valid_len);
        }
    }

    async fn drain_ready_tail(
        shell: &Shell,
        path: &str,
        tail: &mut Tail,
    ) -> Result<Option<Vec<u8>>> {
        let Ok(stat) = shell.stat(path).await else {
            return Ok(None);
        };
        let mut collected = Vec::new();
        while tail.offset() < stat.length {
            let remaining = (stat.length - tail.offset()).min(65536) as u32;
            let bytes = tail
                .read(remaining)
                .await
                .map_err(|code| anyhow::anyhow!("drain embedded {path}: {code}"))?;
            if bytes.is_empty() {
                break;
            }
            collected.extend_from_slice(&bytes);
        }
        Ok((!collected.is_empty()).then_some(collected))
    }

    async fn drain_non_ui_sources(&mut self) -> Result<()> {
        if let Some(bytes) = Self::drain_ready_tail(
            &self.shell,
            &format!("{}/machine/tape", self.agent_path),
            &mut self.tape,
        )
        .await?
        {
            self.tape_buf.extend(bytes);
        }
        self.ingest_tape_lines()?;

        if let Some(bytes) = Self::drain_ready_tail(
            &self.shell,
            &format!("{}/actions/events", self.agent_path),
            &mut self.actions,
        )
        .await?
        {
            self.action_buf.extend(bytes);
        }
        self.ingest_action_lines().await?;

        if let Some(bytes) = Self::drain_ready_tail(
            &self.shell,
            &format!("{}/requests/events", self.agent_path),
            &mut self.requests,
        )
        .await?
        {
            self.request_buf.extend(bytes);
        }
        self.ingest_request_lines().await?;

        if let Some(bytes) = Self::drain_ready_tail(
            &self.shell,
            &format!("{}/io/output", self.agent_path),
            &mut self.output,
        )
        .await?
        {
            self.push_output_chunk(&bytes);
        }
        Ok(())
    }

    async fn drain_all_ready(&mut self) -> Result<()> {
        if let Some(bytes) = Self::drain_ready_tail(
            &self.shell,
            &format!("{}/machine/ui/events", self.agent_path),
            &mut self.ui_events,
        )
        .await?
        {
            self.ui_buf.extend(bytes);
        }
        self.drain_non_ui_sources().await
    }

    async fn process_buffered(&mut self) -> Result<()> {
        self.drain_all_ready().await?;
        self.ingest_tape_lines()?;
        self.ingest_action_lines().await?;
        self.ingest_request_lines().await?;

        // Process non-terminal UI events (Activity/Thinking/Error) before flushing live output
        // so thinking deltas and submission attribution lead assistant text in causal order.
        while ui_buf_next_is_non_terminal(&self.ui_buf) {
            if let Some(line) = next_line(&mut self.ui_buf) {
                self.process_ui_line(&line).await?;
            }
        }

        if !ui_buf_has_input_completed(&self.ui_buf) {
            self.emit_live_output_bytes().await;
        }

        while let Some(line) = next_line(&mut self.ui_buf) {
            let completed = self.process_ui_line(&line).await?;
            if completed {
                break;
            }
        }
        Ok(())
    }

    async fn process_ui_line(&mut self, line: &[u8]) -> Result<bool> {
        if line.is_empty() {
            return Ok(false);
        }
        let event: UiEvent =
            serde_json::from_slice(line).context("embedded ui/events record is not a UiEvent")?;
        match event {
            UiEvent::Activity { snapshot } => match snapshot.state {
                UiActivityState::Running => {
                    self.reconcile_open_request_resolutions().await;
                    self.refresh_current_submission_id().await;
                }
                UiActivityState::Paused => {
                    self.drain_non_ui_sources().await?;
                    self.flush_open_requests().await;
                }
                UiActivityState::Idle => {
                    self.reconcile_open_request_resolutions().await;
                }
            },
            UiEvent::Thinking { snapshot } => {
                if self.current_submission_id.is_none() {
                    self.refresh_current_submission_id().await;
                }
                self.handle_thinking_snapshot(snapshot.state, snapshot.text);
            }
            UiEvent::Error {
                message,
                recoverable,
            } => {
                self.queued.push_back(EmbedEvent::Error {
                    message,
                    recoverable,
                });
            }
            UiEvent::InputCompleted {
                submission_ids,
                status,
                error,
            } => {
                self.drain_non_ui_sources().await?;
                self.reconcile_open_request_resolutions().await;
                let more_finishes = ui_buf_has_input_completed(&self.ui_buf);
                for submission_id in submission_ids {
                    self.finish_submission(submission_id, status, error.clone(), more_finishes)
                        .await;
                }
                return Ok(true);
            }
            UiEvent::AgentSettled {
                quiesced,
                active_children,
                pending_requests,
            } => {
                self.reconcile_open_request_resolutions().await;
                self.queued.push_back(EmbedEvent::AgentSettled {
                    quiesced,
                    active_children,
                    pending_requests,
                });
            }
            UiEvent::ControlResult {
                id,
                command,
                ok,
                detail,
            } => {
                self.queued.push_back(EmbedEvent::ControlResult {
                    id,
                    command,
                    ok,
                    detail,
                });
            }
            UiEvent::Plan { .. } | UiEvent::Notice { .. } => {}
        }
        Ok(false)
    }

    fn ingest_tape_lines(&mut self) -> Result<()> {
        while let Some(line) = next_line(&mut self.tape_buf) {
            if line.is_empty() {
                continue;
            }
            let msg: TapeMessage =
                serde_json::from_slice(&line).context("embedded tape record is not a message")?;
            if msg.role == "assistant" && !msg.content.is_empty() {
                self.tape_assistant_turns.push_back(TapeAssistantTurn {
                    submission_id: msg.submission_id,
                    bytes_len: msg.content.len(),
                });
            }
        }
        Ok(())
    }

    async fn emit_live_output_bytes(&mut self) {
        if self.pending_output_bytes.is_empty() {
            return;
        }
        if self.current_submission_id.is_none() {
            self.refresh_current_submission_id().await;
        }
        let chunk = take_valid_utf8_prefix(&mut self.pending_output_bytes, usize::MAX);
        if !chunk.is_empty() {
            self.emitted_output_bytes_in_turn += chunk.len();
            self.queued.push_back(EmbedEvent::TextDelta {
                submission_id: self.current_submission_id.clone(),
                chunk,
                is_final: false,
            });
        }
    }

    async fn finish_submission(
        &mut self,
        submission_id: String,
        status: UiInputStatus,
        error: Option<String>,
        more_finishes_pending: bool,
    ) {
        let expected_for_submission = self.take_tape_bytes_for_submission(&submission_id);
        let emit_limit = match expected_for_submission {
            Some(total_len) => total_len.saturating_sub(self.emitted_output_bytes_in_turn),
            None => {
                if matches!(status, UiInputStatus::Cancelled | UiInputStatus::Failed)
                    || more_finishes_pending
                {
                    0
                } else {
                    usize::MAX
                }
            }
        };
        if emit_limit > 0 && !self.pending_output_bytes.is_empty() {
            let chunk = take_valid_utf8_prefix(&mut self.pending_output_bytes, emit_limit);
            if !chunk.is_empty() {
                self.emitted_output_bytes_in_turn += chunk.len();
                self.queued.push_back(EmbedEvent::TextDelta {
                    submission_id: Some(submission_id.clone()),
                    chunk,
                    is_final: false,
                });
            }
        }

        if self.thinking_open {
            self.queued.push_back(EmbedEvent::ThinkingDelta {
                submission_id: Some(submission_id.clone()),
                chunk: String::new(),
                is_final: true,
            });
            self.active_thinking.clear();
            self.thinking_open = false;
        }

        self.queued.push_back(EmbedEvent::TextDelta {
            submission_id: Some(submission_id.clone()),
            chunk: String::new(),
            is_final: true,
        });

        if let Some(usage) = self.read_usage_snapshot().await {
            self.queued.push_back(EmbedEvent::Usage {
                submission_id: Some(submission_id.clone()),
                usage,
            });
        }

        self.queued.push_back(EmbedEvent::TurnFinished {
            submission_id,
            status,
            error,
        });
        self.emitted_output_bytes_in_turn = 0;
        self.current_submission_id = None;
        self.refresh_current_submission_id().await;
    }

    fn take_tape_bytes_for_submission(&mut self, submission_id: &str) -> Option<usize> {
        let mut total = 0usize;
        let mut matched = false;
        let mut idx = 0;
        while idx < self.tape_assistant_turns.len() {
            let matches_submission = match &self.tape_assistant_turns[idx].submission_id {
                Some(id) => id == submission_id,
                None => idx == 0 && !matched,
            };
            if matches_submission {
                if let Some(entry) = self.tape_assistant_turns.remove(idx) {
                    total += entry.bytes_len;
                    matched = true;
                }
            } else {
                idx += 1;
            }
        }
        matched.then_some(total)
    }

    fn handle_thinking_snapshot(&mut self, state: UiThinkingState, text: String) {
        let delta = thinking_delta(&self.active_thinking, &text);
        match state {
            UiThinkingState::Streaming => {
                if !delta.is_empty() {
                    self.queued.push_back(EmbedEvent::ThinkingDelta {
                        submission_id: self.current_submission_id.clone(),
                        chunk: delta,
                        is_final: false,
                    });
                }
                self.active_thinking = text;
                self.thinking_open = true;
            }
            UiThinkingState::Complete => {
                if !delta.is_empty() {
                    self.queued.push_back(EmbedEvent::ThinkingDelta {
                        submission_id: self.current_submission_id.clone(),
                        chunk: delta,
                        is_final: false,
                    });
                }
                if self.thinking_open || !text.is_empty() {
                    self.queued.push_back(EmbedEvent::ThinkingDelta {
                        submission_id: self.current_submission_id.clone(),
                        chunk: String::new(),
                        is_final: true,
                    });
                }
                self.active_thinking.clear();
                self.thinking_open = false;
            }
            UiThinkingState::Idle => {
                if self.thinking_open {
                    self.queued.push_back(EmbedEvent::ThinkingDelta {
                        submission_id: self.current_submission_id.clone(),
                        chunk: String::new(),
                        is_final: true,
                    });
                }
                self.active_thinking.clear();
                self.thinking_open = false;
            }
        }
    }

    async fn refresh_current_submission_id(&mut self) {
        let path = format!("{}/machine/ui/queue", self.agent_path);
        let Ok(bytes) = self.shell.cat(&path).await else {
            return;
        };
        if let Ok(queue) = serde_json::from_slice::<UiQueueSnapshot>(&bytes)
            && let Some(active) = queue.active_submission_ids.first()
        {
            self.current_submission_id = Some(active.clone());
        }
    }

    async fn read_usage_snapshot(&self) -> Option<UiUsageSnapshot> {
        let path = format!("{}/machine/ui/usage", self.agent_path);
        let bytes = self.shell.cat(&path).await.ok()?;
        if bytes.is_empty() {
            return None;
        }
        serde_json::from_slice::<UiUsageSnapshot>(&bytes).ok()
    }

    async fn ingest_action_lines(&mut self) -> Result<()> {
        while let Some(line) = next_line(&mut self.action_buf) {
            if line.is_empty() {
                continue;
            }
            let line = std::str::from_utf8(&line)
                .context("embedded actions/events record is not valid UTF-8")?;
            if let Some(action_id) = line.strip_prefix("created:") {
                self.actions_state.entry(action_id.to_string()).or_default();
                continue;
            }
            let Some((action_id, field)) = line.split_once(':') else {
                continue;
            };
            if matches!(field, "result" | "status" | "name") {
                self.handle_action_update(action_id, field).await;
            }
        }
        Ok(())
    }

    async fn handle_action_update(&mut self, action_id: &str, field: &str) {
        let name = self
            .read_action_string(action_id, "name")
            .await
            .unwrap_or_default();
        let status = self
            .read_action_string(action_id, "status")
            .await
            .unwrap_or_default();
        let result_json = self.read_action_json(action_id, "result").await;

        let call_id = result_json
            .as_ref()
            .and_then(|v| v.get("call_id"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let title = result_json
            .as_ref()
            .and_then(|v| v.get("title"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let preview = result_json
            .as_ref()
            .and_then(|v| v.get("result_preview"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);

        let submission_id = result_json
            .as_ref()
            .and_then(|r| r["submission_id"].as_str())
            .map(str::to_owned);
        let track = self.actions_state.entry(action_id.to_string()).or_default();
        if track.name.is_empty() && !name.is_empty() {
            track.name = name;
        }
        if let Some(call_id) = call_id {
            track.call_id = call_id;
        } else if track.call_id.is_empty() {
            track.call_id = action_id.to_string();
        }
        if let Some(title) = title {
            track.title = title;
        } else if track.title.is_empty() {
            track.title = track.name.clone();
        }

        let is_terminal = !status.is_empty() && status != "running";
        if !track.started_emitted && (field == "result" || is_terminal || status == "running") {
            track.started_emitted = true;
            if let Some(preview_val) = &preview
                && !preview_val.is_empty()
                && status == "running"
            {
                track.last_preview = Some(preview_val.clone());
            }
            self.queued.push_back(EmbedEvent::ToolStarted {
                submission_id: submission_id.clone(),
                action_path: format!("{}/actions/{action_id}", self.agent_path),
                call_id: track.call_id.clone(),
                name: track.name.clone(),
                title: track.title.clone(),
            });
            if status == "running"
                && let Some(preview_val) = track.last_preview.clone()
            {
                self.queued.push_back(EmbedEvent::ToolProgress {
                    call_id: track.call_id.clone(),
                    preview: preview_val,
                });
            }
        } else if track.started_emitted
            && !track.finished_emitted
            && field == "result"
            && !is_terminal
            && let Some(preview_val) = &preview
            && !preview_val.is_empty()
            && track.last_preview.as_deref() != Some(preview_val.as_str())
        {
            track.last_preview = Some(preview_val.clone());
            self.queued.push_back(EmbedEvent::ToolProgress {
                call_id: track.call_id.clone(),
                preview: preview_val.clone(),
            });
        }

        if is_terminal && !track.finished_emitted {
            track.finished_emitted = true;
            let result = result_json.as_ref();
            // A refused launch may have a wrapper failure but no process exit.
            let command = result
                .and_then(|r| r.get("presentation"))
                .filter(|p| p["form"] == "command");
            self.queued.push_back(EmbedEvent::ToolFinished {
                submission_id,
                call_id: track.call_id.clone(),
                name: track.name.clone(),
                status,
                preview,
                action_path: format!("{}/actions/{action_id}", self.agent_path),
                preview_truncated: result.and_then(|r| r["preview_truncated"].as_bool()),
                exit_code: command.and_then(|p| p["exit_code"].as_i64()),
                presentation_truncated: command.and_then(|p| p["truncated"].as_bool()),
            });
        }
    }

    async fn read_action_string(&self, action_id: &str, field: &str) -> Option<String> {
        let path = format!("{}/actions/{action_id}/{field}", self.agent_path);
        let bytes = self.shell.cat(&path).await.ok()?;
        let text = String::from_utf8(bytes).ok()?;
        let trimmed = text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }

    async fn read_action_json(&self, action_id: &str, field: &str) -> Option<serde_json::Value> {
        let path = format!("{}/actions/{action_id}/{field}", self.agent_path);
        let bytes = self.shell.cat(&path).await.ok()?;
        if bytes.is_empty() {
            return None;
        }
        serde_json::from_slice(&bytes).ok()
    }

    async fn ingest_request_lines(&mut self) -> Result<()> {
        while let Some(line) = next_line(&mut self.request_buf) {
            if line.is_empty() {
                continue;
            }
            let line =
                std::str::from_utf8(&line).context("embedded request event is not valid UTF-8")?;
            if let Some(request_id) = line.strip_prefix("created:") {
                if !self.emitted_requests.contains(request_id)
                    && !self.resolved_requests.contains(request_id)
                    && !self.open_requests.iter().any(|id| id == request_id)
                {
                    self.open_requests.push_back(request_id.to_string());
                }
                continue;
            }
            let Some((request_id, field)) = line.split_once(':') else {
                continue;
            };
            if field == "options" && !self.emitted_requests.contains(request_id) {
                self.emit_request(request_id).await;
            }
            if matches!(field, "response" | "status") {
                self.resolve_request_if_terminal(request_id).await;
            }
        }
        Ok(())
    }

    async fn flush_open_requests(&mut self) {
        let pending = std::mem::take(&mut self.open_requests);
        for request_id in pending {
            if !self.emitted_requests.contains(&request_id) {
                self.emit_request(&request_id).await;
            }
        }
    }

    async fn reconcile_open_request_resolutions(&mut self) {
        let unresolved: Vec<String> = self
            .emitted_requests
            .iter()
            .filter(|id| !self.resolved_requests.contains(*id))
            .cloned()
            .collect();
        for request_id in unresolved {
            self.resolve_request_if_terminal(&request_id).await;
        }
    }

    async fn resolve_request_if_terminal(&mut self, request_id: &str) {
        if self.resolved_requests.contains(request_id) {
            return;
        }
        let tracked = self.emitted_requests.contains(request_id)
            || self.open_requests.iter().any(|id| id == request_id);
        if !tracked {
            return;
        }
        let status_path = format!("{}/requests/{request_id}/status", self.agent_path);
        let Ok(bytes) = self.shell.cat(&status_path).await else {
            return;
        };
        let Ok(status_text) = String::from_utf8(bytes) else {
            return;
        };
        let status = status_text.trim();
        if !is_terminal_request_status(status) {
            return;
        }
        self.open_requests.retain(|id| id != request_id);
        if self.resolved_requests.insert(request_id.to_string()) {
            self.queued.push_back(EmbedEvent::YieldResolved {
                request_id: request_id.to_string(),
                status: status.to_string(),
            });
        }
    }

    async fn emit_request(&mut self, request_id: &str) {
        if !self.emitted_requests.insert(request_id.to_string()) {
            return;
        }
        self.open_requests.retain(|id| id != request_id);
        let base = format!("{}/requests/{request_id}", self.agent_path);
        let kind = self
            .shell
            .cat(&format!("{base}/kind"))
            .await
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let prompt = self
            .shell
            .cat(&format!("{base}/prompt"))
            .await
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_default();
        let options_doc = self
            .shell
            .cat(&format!("{base}/options"))
            .await
            .ok()
            .filter(|b| !b.is_empty())
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());

        let parsed = parse_request_options(options_doc.as_ref());

        self.queued.push_back(EmbedEvent::PendingRequest {
            request_id: request_id.to_string(),
            kind,
            title: parsed.title,
            prompt,
            options: parsed.options,
            default_option: parsed.default_option,
            questions: parsed.questions,
            capability: parsed.capability,
            reason: parsed.reason,
            presentation: parsed.presentation,
        });
    }
}
