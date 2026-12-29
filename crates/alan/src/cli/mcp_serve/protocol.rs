//! JSON-RPC 2.0, MCP (`2024-11-05`) protocol definitions, and non-blocking event collector.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex as StdMutex};

use alan_agent_protocol::{UiInputStatus, UiUsageSnapshot};
use alan_os_host::{EmbedEvent, EmbedEventStream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;

pub(crate) const JSONRPC_VERSION: &str = "2.0";
pub(crate) const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

pub(crate) const PARSE_ERROR: i64 = -32700;
pub(crate) const INVALID_REQUEST: i64 = -32600;
pub(crate) const METHOD_NOT_FOUND: i64 = -32601;
pub(crate) const INVALID_PARAMS: i64 = -32602;
pub(crate) const INTERNAL_ERROR: i64 = -32603;

#[derive(Debug, Deserialize)]
pub(crate) struct JsonRpcRequest {
    pub(crate) jsonrpc: String,
    #[serde(default)]
    pub(crate) id: Option<Value>,
    pub(crate) method: String,
    #[serde(default)]
    pub(crate) params: Option<Value>,
}

#[derive(Debug, Serialize)]
pub(crate) struct JsonRpcError {
    pub(crate) code: i64,
    pub(crate) message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) data: Option<Value>,
}

#[derive(Debug, Serialize)]
pub(crate) struct JsonRpcResponse {
    pub(crate) jsonrpc: &'static str,
    pub(crate) id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    pub(crate) fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION,
            id,
            result: Some(result),
            error: None,
        }
    }

    pub(crate) fn err(id: Value, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION,
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

/// Format an MCP `tools/call` text result payload as compact JSON.
pub(crate) fn tool_text_result(payload: Value, is_error: bool) -> Value {
    let text = serde_json::to_string(&payload).unwrap_or_else(|_| payload.to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error,
    })
}

/// Return MCP `initialize` result for protocol version `2024-11-05`.
pub(crate) fn initialize_result() -> Value {
    json!({
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": {
            "tools": {},
            "resources": {},
        },
        "serverInfo": {
            "name": "alan-mcp",
            "version": env!("CARGO_PKG_VERSION"),
        },
    })
}

/// Return the 7 coarse-grained MCP tool definitions for `tools/list`.
pub(crate) fn tool_definitions() -> Value {
    json!({
        "tools": [
            {
                "name": "alan_start",
                "description": "Bind or create a scoped Agent Process inside the canonical Alan host (fail-closed with HOST_NOT_RUNNING when offline unless mcp-serve was launched with --isolated). Returns delegation_state, mount_count, and non-secret active grants. Attachments start read-only until granted under ADR-0071. A cwd alone grants no access.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "cwd": { "type": "string", "description": "Optional project directory (must fall within explicit grants)." },
                        "grants": { "type": "array", "items": { "type": "string" }, "description": "Saved System Store Host Mount grant IDs." },
                        "posture": { "type": "string", "enum": ["governed", "confined-smart", "confined-trusted"], "description": "Confined invocation trust posture (unsafe-host-account is forbidden)." },
                        "packages": { "type": "array", "items": { "type": "string" }, "description": "Quartermaster package IDs to activate." },
                        "fileservers": { "type": "array", "items": { "type": "string" }, "description": "Fileserver specs (<id>[:ro|rw][:net])." },
                        "resume_rollout_id": { "type": "string", "description": "Optional rollout ID to resume." },
                        "ephemeral": { "type": "boolean", "description": "Disable rollout persistence and project startup ledger." },
                        "reify_ro": { "type": "string", "description": "Optional read-only macOS NFSv3 mount directory." },
                        "attach_runtime_dir": { "type": "string", "description": "Attach to an existing live Alan instance runtime directory instead of booting." }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "alan_submit",
                "description": "Submit once and save submission_id. Use intent=command for a direct command without a model in an authorized working directory.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "instance_id": { "type": "string" },
                        "prompt": { "type": "string" },
                        "goal": {
                            "type": "object",
                            "description": "Attach a saved goal objective for this force_agent follow_up. On completion, inspect alan_wait.artifact_check.accepted separately from turn status.",
                            "properties": {
                                "id": { "type": "string", "format": "uuid" },
                                "revision": { "type": "integer", "minimum": 1 }
                            },
                            "required": ["id", "revision"], "additionalProperties": false
                        },
                        "target": { "type": "string", "description": "Target agent path (default /agent/root)." },
                        "mode": { "type": "string", "enum": ["steer", "follow_up", "next_turn"] },
                        "intent": { "type": "string", "enum": ["agent", "force_agent", "command"] },
                        "response_schema": { "type": "object", "description": "Optional per-turn JSON Schema." },
                        "reasoning_effort": { "type": "string", "enum": ["none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"], "description": "Optional per-turn reasoning/thinking effort override." }
                    },
                    "required": ["instance_id", "prompt"],
                    "additionalProperties": false
                }
            },
            {
                "name": "alan_wait",
                "description": "Wait for settlement, a turn or a yield. Queued results stop at each turn_finished boundary with submission_id. For goal submissions require artifact_check.accepted=true independently of turn status. After timeout wait again without resubmitting.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "instance_id": { "type": "string" },
                        "target": { "type": "string" },
                        "until": { "type": "string", "enum": ["settled", "yield", "turn_finished"] },
                        "timeout_ms": { "type": "integer", "minimum": 1 }
                    },
                    "required": ["instance_id"],
                    "additionalProperties": false
                }
            },
            {
                "name": "alan_respond_yield",
                "description": "Answer a structured task question on the delegated Process. Leave approval and access requests for the user.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "instance_id": { "type": "string" },
                        "request_id": { "type": "string" },
                        "response": {},
                        "target": { "type": "string" }
                    },
                    "required": ["instance_id", "request_id", "response"],
                    "additionalProperties": false
                }
            },
            {
                "name": "alan_control",
                "description": "Send a machine/ctl control verb to the target Agent Process (progress, interrupt, compact, rollback, rollback_if_current CAS, queue controls, or model/cwd/posture updates within boot ceiling).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "instance_id": { "type": "string" },
                        "verb": {
                            "type": "string",
                            "enum": [
                                "progress",
                                "compact",
                                "interrupt",
                                "clear_queue",
                                "continue_queue",
                                "reset_session",
                                "rollback",
                                "rollback_if_current",
                                "select_model",
                                "set_project_cwd",
                                "set_trust_posture"
                            ],
                            "description": "Control verb to dispatch to machine/ctl."
                        },
                        "args": {
                            "type": "object",
                            "description": "Verb-specific arguments: progress { text } (live status for the delegated process, no model call), interrupt { submission_id? }, rollback { turns? }, rollback_if_current { checkpoint, turns? }, select_model { model }, set_project_cwd { path }, set_trust_posture { posture }.",
                            "properties": {
                                "text": { "type":"string", "minLength":1, "maxLength":240, "description":"Single-line external progress, no secrets." },
                                "submission_id": { "type": "string", "description": "Optional submission ID for interrupt." },
                                "turns": { "type": "integer", "minimum": 1, "description": "Turns to roll back (default 1) for rollback / rollback_if_current." },
                                "checkpoint": { "type": "string", "pattern": "^sha256:[0-9a-fA-F]{64}$", "description": "Expected current tape checkpoint (sha256:<64 hex>) for rollback_if_current CAS." },
                                "model": { "type": "string", "description": "Model identifier for select_model." },
                                "path": { "type": "string", "description": "Absolute namespace path for set_project_cwd." },
                                "posture": { "type": "string", "enum": ["governed", "confined-smart", "confined-trusted"], "description": "Narrowing-only trust posture; runtime automation permits narrowing to governed (widening requires owner authority)." }
                            },
                            "additionalProperties": false
                        },
                        "target": { "type": "string" }
                    },
                    "required": ["instance_id", "verb"],
                    "additionalProperties": false
                }
            },
            {
                "name": "alan_inspect",
                "description": "Read Client-visible aP paths. Inspect <action_path>/result for metadata or page <action_path>/output using next_offset when truncated.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "instance_id": { "type": "string" },
                        "path": { "type": "string" },
                        "offset": { "type": "integer", "minimum": 0 },
                        "max_bytes": { "type": "integer", "minimum": 1 }
                    },
                    "required": ["instance_id", "path"],
                    "additionalProperties": false
                }
            },
            {
                "name": "alan_stop",
                "description": "Flush checkpoints and stop an owned Alan instance (or detach from an attached instance).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "instance_id": { "type": "string" }
                    },
                    "required": ["instance_id"],
                    "additionalProperties": false
                }
            }
        ]
    })
}

/// Build MCP `resources/list` entries for all active instances.
pub(crate) fn list_resources_for_instances(instances: &[(String, String)]) -> Vec<Value> {
    let mut resources = Vec::new();
    for (id, default_target) in instances {
        resources.push(json!({
            "uri": format!("alan://{id}{default_target}/namespace"),
            "name": format!("{id}:namespace"),
            "description": "Target Agent mount points and permissions",
            "mimeType": "text/plain",
        }));
        resources.push(json!({
            "uri": format!("alan://{id}{default_target}/machine/ui/activity"),
            "name": format!("{id}:activity"),
            "description": "Live target Agent UI activity snapshot",
            "mimeType": "application/json",
        }));
        resources.push(json!({
            "uri": format!("alan://{id}{default_target}/machine/ui/plan"),
            "name": format!("{id}:plan"),
            "description": "Live target Agent UI plan snapshot",
            "mimeType": "application/json",
        }));
        resources.push(json!({
            "uri": format!("alan://{id}{default_target}/machine/tape"),
            "name": format!("{id}:tape"),
            "description": "Target Agent append-only JSONL tape",
            "mimeType": "application/x-ndjson",
        }));
        resources.push(json!({
            "uri": format!("alan://{id}/proc"),
            "name": format!("{id}:proc"),
            "description": "Alan OS process directory listing",
            "mimeType": "text/plain",
        }));
    }
    resources
}

#[derive(Default)]
pub(crate) struct EventBuffer {
    pub(crate) events: VecDeque<EmbedEvent>,
    pub(crate) base_seq: usize,
    pub(crate) wait_cursor: usize,
    pub(crate) closed: bool,
    pub(crate) pending_submissions: Vec<String>,
    pub(crate) goals: BTreeMap<String, crate::cli::goal::Reference>,
    next_control_wait_id: u64,
    control_wait_floors: Vec<(u64, usize)>,
}

impl EventBuffer {
    pub(crate) fn end_seq(&self) -> usize {
        self.base_seq + self.events.len()
    }

    pub(crate) fn reclaim_consumed(&mut self) {
        let min_floor = self
            .control_wait_floors
            .iter()
            .map(|(_, seq)| *seq)
            .min()
            .unwrap_or(self.wait_cursor);
        let safe_seq = self.wait_cursor.min(min_floor);
        let reclaim = safe_seq
            .saturating_sub(self.base_seq)
            .min(self.events.len());
        for _ in 0..reclaim {
            self.events.pop_front();
        }
        self.base_seq += reclaim;
    }
}

/// RAII guard pinning `EventBuffer` retention from `start_seq` until control acknowledgment ends.
pub(crate) struct ControlWaitGuard {
    collector: Arc<EventCollector>,
    id: u64,
    pub(crate) start_seq: usize,
}

impl Drop for ControlWaitGuard {
    fn drop(&mut self) {
        let mut guard = self
            .collector
            .buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.control_wait_floors.retain(|(id, _)| *id != self.id);
        guard.reclaim_consumed();
    }
}

/// Non-blocking shared buffer fed by a background `EmbedEventStream` task.
pub(crate) struct EventCollector {
    pub(crate) buffer: StdMutex<EventBuffer>,
    // One consumer per cursor. A timeout retains the evidence already scanned.
    pub(crate) wait: tokio::sync::Mutex<WaitAccumulator>,
    pub(crate) notify: Arc<Notify>,
    stop_tx: StdMutex<Option<oneshot::Sender<()>>>,
    task: StdMutex<Option<JoinHandle<()>>>,
}

impl EventCollector {
    pub(crate) fn start(mut stream: EmbedEventStream) -> Arc<Self> {
        let notify = Arc::new(Notify::new());
        let (stop_tx, mut stop_rx) = oneshot::channel();
        let collector = Arc::new(Self {
            buffer: StdMutex::new(EventBuffer::default()),
            wait: Default::default(),
            notify: Arc::clone(&notify),
            stop_tx: StdMutex::new(Some(stop_tx)),
            task: StdMutex::new(None),
        });
        let weak = Arc::downgrade(&collector);
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = &mut stop_rx => break,
                    ev = stream.next_event() => {
                        let Some(target) = weak.upgrade() else { break };
                        match ev {
                            Ok(event) => {
                                target
                                    .buffer
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                                    .events
                                    .push_back(event);
                                target.notify.notify_waiters();
                            }
                            Err(_) => {
                                target.mark_closed();
                                break;
                            }
                        }
                    }
                }
            }
        });
        *collector
            .task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle);
        collector
    }

    pub(crate) fn record_submission(&self, submission_id: String) {
        self.buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pending_submissions
            .push(submission_id);
    }

    pub(crate) fn register_control_wait(self: &Arc<Self>) -> ControlWaitGuard {
        let (id, start_seq) = {
            let mut guard = self
                .buffer
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.next_control_wait_id += 1;
            let id = guard.next_control_wait_id;
            let start_seq = guard.end_seq();
            guard.control_wait_floors.push((id, start_seq));
            (id, start_seq)
        };
        ControlWaitGuard {
            collector: Arc::clone(self),
            id,
            start_seq,
        }
    }

    pub(crate) fn mark_closed(&self) {
        self.buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .closed = true;
        self.notify.notify_waiters();
    }

    pub(crate) async fn stop(&self) {
        let tx = self
            .stop_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
        let handle = self
            .task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
        self.mark_closed();
    }
}

#[derive(Default)]
pub(crate) struct WaitAccumulator {
    pub(crate) goal: Option<crate::cli::goal::Reference>,
    pub(crate) submission_id: Option<String>,
    pub(crate) answer: String,
    pub(crate) actions: BTreeMap<String, Value>,
    pub(crate) pending_yields: BTreeMap<String, Value>,
    pub(crate) usage: Option<UiUsageSnapshot>,
    pub(crate) turn_status: Option<UiInputStatus>,
    pub(crate) error: Option<String>,
    pub(crate) stop_reason: Option<&'static str>,
}

pub(crate) fn scan_wait_events(
    buffer: &mut EventBuffer,
    until: &str,
    acc: &mut WaitAccumulator,
) -> bool {
    let matched = scan_wait_events_inner(buffer, until, acc);
    buffer.reclaim_consumed();
    matched
}

fn scan_wait_events_inner(
    buffer: &mut EventBuffer,
    until: &str,
    acc: &mut WaitAccumulator,
) -> bool {
    // A new submission can arrive between completion and settlement.
    if acc.turn_status.is_some()
        && (!buffer.pending_submissions.is_empty() || until == "turn_finished")
    {
        acc.stop_reason = Some("turn_finished");
        return true;
    }
    while buffer.wait_cursor < buffer.end_seq() {
        let rel = buffer.wait_cursor - buffer.base_seq;
        buffer.wait_cursor += 1;
        match &buffer.events[rel] {
            EmbedEvent::TextDelta {
                submission_id,
                chunk,
                ..
            } => {
                if buffer.pending_submissions.is_empty()
                    || submission_id
                        .as_ref()
                        .is_none_or(|id| buffer.pending_submissions.iter().any(|p| p == id))
                {
                    acc.answer.push_str(chunk);
                }
            }
            event @ (EmbedEvent::ToolStarted { action_path, .. }
            | EmbedEvent::ToolFinished { action_path, .. }) => {
                let mut action = crate::cli::ns::embed_event_to_json(event);
                if matches!(event, EmbedEvent::ToolStarted { .. }) {
                    action["status"] = json!("running");
                }
                acc.actions.insert(action_path.clone(), action);
            }
            EmbedEvent::PendingRequest {
                request_id,
                kind,
                title,
                prompt,
                options,
                default_option,
                questions,
                ..
            } => {
                let already_resolved_in_buffer =
                    buffer.events.range((rel + 1)..).any(|future_ev| {
                        matches!(
                            future_ev,
                            EmbedEvent::YieldResolved { request_id: rid, .. } if rid == request_id
                        )
                    });
                if !already_resolved_in_buffer {
                    acc.pending_yields.insert(
                        request_id.clone(),
                        json!({
                            "request_id": request_id, "kind": kind, "title": title,
                            "prompt": prompt, "options": options, "default_option": default_option, "questions": questions,
                        }),
                    );
                    acc.stop_reason = Some("yield");
                    return true;
                }
            }
            EmbedEvent::YieldResolved { request_id, .. } => {
                acc.pending_yields.remove(request_id);
            }
            EmbedEvent::Usage {
                submission_id,
                usage,
            } => {
                if buffer.pending_submissions.is_empty()
                    || submission_id
                        .as_ref()
                        .is_none_or(|id| buffer.pending_submissions.iter().any(|p| p == id))
                {
                    acc.usage = Some(usage.clone());
                }
            }
            EmbedEvent::Error {
                message,
                recoverable,
            } => {
                if !recoverable || acc.error.is_none() {
                    acc.error = Some(message.clone());
                }
            }
            EmbedEvent::TurnFinished {
                submission_id,
                status,
                error,
            } => {
                let had_pending = !buffer.pending_submissions.is_empty();
                let before = buffer.pending_submissions.len();
                buffer.pending_submissions.retain(|id| id != submission_id);
                let matched = buffer.pending_submissions.len() != before;
                if !had_pending || matched {
                    acc.submission_id = Some(submission_id.clone());
                    acc.turn_status = Some(*status);
                    acc.goal = buffer.goals.remove(submission_id);
                    if let Some(err) = error {
                        acc.error = Some(err.clone());
                    } else if *status == UiInputStatus::Completed {
                        acc.error = None;
                    }
                    if acc.goal.is_some()
                        || until == "turn_finished"
                        || !buffer.pending_submissions.is_empty()
                    {
                        acc.stop_reason = Some("turn_finished");
                        return true;
                    }
                }
            }
            EmbedEvent::AgentSettled { quiesced: true, .. }
                if buffer.pending_submissions.is_empty() =>
            {
                acc.stop_reason = Some("settled");
                return true;
            }
            _ => {}
        }
    }
    if buffer.closed {
        acc.stop_reason = Some("closed");
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_buffer_reclaims_consumed_prefix_while_respecting_control_floors() {
        let mut buf = EventBuffer::default();
        buf.events.push_back(EmbedEvent::TextDelta {
            submission_id: Some("s1".into()),
            chunk: "a".into(),
            is_final: true,
        });
        buf.events.push_back(EmbedEvent::AgentSettled {
            quiesced: true,
            active_children: 0,
            pending_requests: 0,
        });
        // Pin an active control wait at seq 2 before scanning earlier events.
        buf.control_wait_floors.push((1, buf.end_seq()));
        buf.events.push_back(EmbedEvent::ControlResult {
            id: "c1".into(),
            command: "compact".into(),
            ok: true,
            detail: None,
        });

        let mut acc = WaitAccumulator::default();
        assert!(scan_wait_events(&mut buf, "settled", &mut acc));
        // Scan consumed [0..2), so all 2 pre-control events are reclaimed despite active floor at 2.
        assert_eq!(buf.base_seq, 2);
        assert_eq!(buf.events.len(), 1);

        // Pin at seq 2; if wait_cursor advances past 2 while guard is still active, seq 2 stays.
        assert!(!scan_wait_events(&mut buf, "settled", &mut acc));
        assert_eq!(buf.wait_cursor, 3);
        assert_eq!(buf.base_seq, 2);
        assert_eq!(buf.events.len(), 1);

        // Once the control wait floor releases, remaining consumed events are reclaimed.
        buf.control_wait_floors.clear();
        buf.reclaim_consumed();
        assert_eq!(buf.base_seq, 3);
        assert!(buf.events.is_empty());
    }

    #[test]
    fn resumed_wait_stops_before_the_next_queued_answer() {
        let mut buf = EventBuffer::default();
        buf.pending_submissions
            .extend(["first".into(), "second".into()]);
        let text = |id: &str, chunk: &str| EmbedEvent::TextDelta {
            submission_id: Some(id.into()),
            chunk: chunk.into(),
            is_final: false,
        };
        let done = |id: &str| EmbedEvent::TurnFinished {
            submission_id: id.into(),
            status: UiInputStatus::Completed,
            error: None,
        };
        buf.events.push_back(text("first", "par"));
        let mut acc = WaitAccumulator::default();
        assert!(!scan_wait_events(&mut buf, "settled", &mut acc));
        buf.events.extend([
            text("first", "tial"),
            done("first"),
            text("second", "next"),
            done("second"),
            EmbedEvent::AgentSettled {
                quiesced: true,
                active_children: 0,
                pending_requests: 0,
            },
        ]);
        assert!(scan_wait_events(&mut buf, "settled", &mut acc));
        assert_eq!(acc.submission_id.as_deref(), Some("first"));
        assert_eq!(acc.answer, "partial");
        assert_eq!(acc.stop_reason, Some("turn_finished"));
        let mut next = WaitAccumulator::default();
        assert!(scan_wait_events(&mut buf, "settled", &mut next));
        assert_eq!(next.submission_id.as_deref(), Some("second"));
        assert_eq!(next.answer, "next");
        assert_eq!(next.stop_reason, Some("settled"));
    }

    #[test]
    fn alan_submit_schema_exposes_reasoning_effort() {
        let tools = tool_definitions();
        let submit = tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "alan_submit")
            .expect("alan_submit tool");
        let effort = &submit["inputSchema"]["properties"]["reasoning_effort"];
        assert_eq!(effort["type"], "string");
        assert!(
            effort["enum"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "high")
        );
    }

    #[test]
    fn tool_text_result_emits_compact_single_line_json() {
        let res = tool_text_result(
            json!({ "ok": true, "nested": { "a": 1, "b": [2, 3] } }),
            false,
        );
        let text = res["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains('\n'), "expected compact JSON, got: {text}");
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["nested"]["b"], json!([2, 3]));
    }

    #[test]
    fn alan_control_schema_declares_verb_enum_and_cas_args() {
        let tools = tool_definitions();
        let ctl = tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "alan_control")
            .expect("alan_control tool");
        let verbs: Vec<&str> = ctl["inputSchema"]["properties"]["verb"]["enum"]
            .as_array()
            .expect("verb enum")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for expected in [
            "progress",
            "compact",
            "interrupt",
            "clear_queue",
            "continue_queue",
            "reset_session",
            "rollback",
            "rollback_if_current",
            "select_model",
            "set_project_cwd",
            "set_trust_posture",
        ] {
            assert!(
                verbs.contains(&expected),
                "missing verb `{expected}` in {verbs:?}"
            );
        }
        let checkpoint = &ctl["inputSchema"]["properties"]["args"]["properties"]["checkpoint"];
        assert_eq!(checkpoint["type"], "string");
        assert!(checkpoint["pattern"].as_str().unwrap().contains("sha256:"));
    }
}
