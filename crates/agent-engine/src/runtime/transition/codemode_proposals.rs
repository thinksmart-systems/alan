//! Governed dispatch for `codemode` `Compute -> Propose` batches (`dispatch_proposals: true`)
//! and durable restart recovery for paused file-proposal replay batches.

use std::sync::Arc;

use alan_agent_protocol::{Event, ToolCapability};
use anyhow::Result;
use serde_json::{Value, json};

use super::*;
use crate::agent_machine::PendingToolReplayBatch;
use crate::agent_machine::pending_tool_replay::is_durable_file_replay_batch;
use crate::runtime::mcp::canonical_mcp_tool_name;
use crate::runtime::mcp::inbox::{Pending, PendingEffect};
use crate::runtime::turn_support::tool_result_preview;
use crate::tape::ToolRequest;

pub(super) enum McpPendingResolution {
    Ready(ToolCapability),
    Rejected,
    Cancelled { discard_pending: bool },
}

pub(super) struct RejectedProposalCall {
    call: NormalizedToolCall,
    payload: Value,
}

enum TranslatedProposal {
    File(NormalizedToolCall),
    Mcp {
        server: String,
        tool: String,
        schema_revision: String,
        arguments: Value,
    },
    Invalid {
        name: String,
        arguments: Value,
        error_code: &'static str,
        message: String,
    },
}

fn translate_proposal(call_id: &str, raw: &Value) -> TranslatedProposal {
    let Some(obj) = raw.as_object() else {
        return TranslatedProposal::Invalid {
            name: "codemode_proposal".to_string(),
            arguments: json!({}),
            error_code: "CODEMODE_PROPOSAL_INVALID",
            message: "proposal entry must be a JSON object".to_string(),
        };
    };
    let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "edit_file" => {
            let path = obj.get("path").and_then(Value::as_str);
            let old_string = obj.get("old_string").and_then(Value::as_str);
            let new_string = obj.get("new_string").and_then(Value::as_str);
            let replace_all = obj
                .get("replace_all")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            match (path, old_string, new_string) {
                (Some(path), Some(old_string), Some(new_string))
                    if !path.trim().is_empty() && !old_string.is_empty() =>
                {
                    let mut arguments = json!({
                        "path": path,
                        "old_string": old_string,
                        "new_string": new_string,
                    });
                    if replace_all {
                        arguments["replace_all"] = Value::Bool(true);
                    }
                    TranslatedProposal::File(NormalizedToolCall {
                        id: call_id.to_string(),
                        name: "edit_file".to_string(),
                        arguments,
                    })
                }
                _ => TranslatedProposal::Invalid {
                    name: "edit_file".to_string(),
                    arguments: json!({}),
                    error_code: "CODEMODE_PROPOSAL_INVALID",
                    message: "edit_file proposal requires non-empty `path`, non-empty `old_string`, and string `new_string`".to_string(),
                },
            }
        }
        "write_file" => {
            let path = obj.get("path").and_then(Value::as_str);
            let content = obj.get("content").and_then(Value::as_str);
            match (path, content) {
                (Some(path), Some(content)) if !path.trim().is_empty() => {
                    TranslatedProposal::File(NormalizedToolCall {
                        id: call_id.to_string(),
                        name: "write_file".to_string(),
                        arguments: json!({
                            "path": path,
                            "content": content,
                        }),
                    })
                }
                _ => TranslatedProposal::Invalid {
                    name: "write_file".to_string(),
                    arguments: json!({}),
                    error_code: "CODEMODE_PROPOSAL_INVALID",
                    message: "write_file proposal requires non-empty `path` and string `content`"
                        .to_string(),
                },
            }
        }
        "mcp_call" => {
            // Guest-supplied `effect_id` / `effectId` fields are never read or forwarded;
            // Host `mcpfs/invoke.rs` always mints a fresh Host-owned `Uuid`.
            let server = obj.get("server").and_then(Value::as_str);
            let tool = obj.get("tool").and_then(Value::as_str);
            let schema_revision = obj.get("schema_revision").and_then(Value::as_str);
            let arguments = obj.get("arguments").filter(|v| v.is_object()).cloned();
            match (server, tool, schema_revision, arguments) {
                (Some(server), Some(tool), Some(schema_revision), Some(arguments))
                    if !server.trim().is_empty()
                        && !tool.trim().is_empty()
                        && !schema_revision.trim().is_empty() =>
                {
                    TranslatedProposal::Mcp {
                        server: server.to_string(),
                        tool: tool.to_string(),
                        schema_revision: schema_revision.to_string(),
                        arguments,
                    }
                }
                _ => TranslatedProposal::Invalid {
                    name: "mcp_call".to_string(),
                    arguments: json!({}),
                    error_code: "CODEMODE_PROPOSAL_INVALID",
                    message: "mcp_call proposal requires `server`, `tool`, `schema_revision`, and object `arguments`".to_string(),
                },
            }
        }
        other => TranslatedProposal::Invalid {
            name: if other.is_empty() {
                "codemode_proposal".to_string()
            } else {
                other.to_string()
            },
            arguments: json!({}),
            error_code: "CODEMODE_PROPOSAL_INVALID",
            message: format!("unsupported codemode proposal kind `{other}`"),
        },
    }
}

pub(in crate::runtime) fn is_staged_codemode_proposal(call: &NormalizedToolCall) -> bool {
    call.id.contains(":p:") || mcp_file::is_call(call)
}

/// Project any Host paths and scrub secret tokens from `codemode` proposal arguments
/// before recording them in synthetic Tape `ToolRequest`s (which `llm/input_projection.rs`
/// forwards to subsequent model calls) or rollout records, while leaving the executable
/// `NormalizedToolCall` arguments untouched.
pub(in crate::runtime) fn project_and_redact_proposal_arguments(
    arguments: &Value,
    adapter: Option<&Arc<dyn crate::tools::ToolExecutionAdapter>>,
) -> Value {
    let mut out = crate::evidence::redact_evidence_payload(arguments);
    project_and_scrub_value(&mut out, adapter);
    out
}

fn project_and_scrub_value(
    value: &mut Value,
    adapter: Option<&Arc<dyn crate::tools::ToolExecutionAdapter>>,
) {
    match value {
        Value::String(text) => {
            if let Some(adapter) = adapter {
                *text = adapter.project_text(text);
            }
            *text = crate::evidence::redact_secret_tokens(text);
        }
        Value::Array(items) => {
            for item in items {
                project_and_scrub_value(item, adapter);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                project_and_scrub_value(item, adapter);
            }
        }
        _ => {}
    }
}

pub(in crate::runtime) fn redacted_synthetic_tool_request(
    call: &NormalizedToolCall,
    adapter: Option<&Arc<dyn crate::tools::ToolExecutionAdapter>>,
) -> ToolRequest {
    ToolRequest {
        id: call.id.clone(),
        name: call.name.clone(),
        arguments: project_and_redact_proposal_arguments(&call.arguments, adapter),
    }
}

fn state_projection_adapter(
    state: &RuntimeLoopState,
) -> Option<Arc<dyn crate::tools::ToolExecutionAdapter>> {
    state
        .tool_execution()
        .execution_binding()
        .and_then(|binding| binding.adapter())
}

fn tape_has_tool_request(machine: &AgentMachine, call_id: &str) -> bool {
    machine.messages().iter().any(|msg| match msg {
        crate::tape::Message::Assistant { tool_requests, .. } => {
            tool_requests.iter().any(|req| req.id == call_id)
        }
        _ => false,
    })
}

/// Stage validated proposals from one completed `codemode` call (whether final or non-final
/// in the model's tool batch) without performing remote I/O.
///
/// Flushes observed taint durably before staging; file proposals become `NormalizedToolCall`s
/// and `mcp_call` proposals are staged as `PendingEffect::Deferred` in `McpInbox`.
pub(super) async fn stage_proposals(
    state: &mut RuntimeLoopState,
    parent_call_id: &str,
    proposals: &[Value],
) -> Result<(Vec<NormalizedToolCall>, Vec<RejectedProposalCall>)> {
    if state.machine.is_context_tainted() {
        state.machine.flush_recorder().await?;
    }

    let mut rejected: Vec<RejectedProposalCall> = Vec::new();
    let mut staged: Vec<NormalizedToolCall> = Vec::new();

    for (idx, raw) in proposals.iter().enumerate() {
        let call_id = format!("{parent_call_id}:p:{idx}");
        match translate_proposal(&call_id, raw) {
            TranslatedProposal::File(call) => staged.push(call),
            TranslatedProposal::Mcp {
                server,
                tool,
                schema_revision,
                arguments,
            } => {
                let canonical_name = canonical_mcp_tool_name(&server, &tool)
                    .unwrap_or_else(|_| "mcp_call".to_string());
                let Some(port) = state.environment.codemode_mcp_proposal_port().cloned() else {
                    rejected.push(RejectedProposalCall {
                        call: NormalizedToolCall {
                            id: call_id,
                            name: canonical_name,
                            arguments,
                        },
                        payload: json!({
                            "success": false,
                            "error_code": "MCP_SERVER_UNAVAILABLE",
                            "error": format!(
                                "MCP server `{server}` is not available for governed proposals in this Process"
                            ),
                            "server": server,
                            "tool": tool,
                        }),
                    });
                    continue;
                };
                match state.environment.mcp_inbox.stage_deferred_proposal(
                    port,
                    server.clone(),
                    tool.clone(),
                    schema_revision,
                    arguments.clone(),
                ) {
                    Ok(call) => staged.push(call),
                    Err(err) => rejected.push(RejectedProposalCall {
                        call: NormalizedToolCall {
                            id: call_id,
                            name: canonical_name,
                            arguments,
                        },
                        payload: json!({
                            "success": false,
                            "error_code": "MCP_PROPOSAL_QUEUE_FULL",
                            "error": err.to_string(),
                            "server": server,
                            "tool": tool,
                        }),
                    }),
                }
            }
            TranslatedProposal::Invalid {
                name,
                arguments,
                error_code,
                message,
            } => rejected.push(RejectedProposalCall {
                call: NormalizedToolCall {
                    id: call_id,
                    name,
                    arguments,
                },
                payload: json!({
                    "success": false,
                    "error_code": error_code,
                    "error": message,
                }),
            }),
        }
    }

    Ok((staged, rejected))
}

/// Record pre-dispatch rejected proposal calls on Tape once all preceding model calls settle.
pub(super) async fn record_rejected_proposals<E, F>(
    state: &mut RuntimeLoopState,
    rejected: Vec<RejectedProposalCall>,
    emit: &mut E,
) where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    if rejected.is_empty() {
        return;
    }
    let adapter = state_projection_adapter(state);
    let requests = rejected
        .iter()
        .map(|item| redacted_synthetic_tool_request(&item.call, adapter.as_ref()))
        .collect();
    state
        .machine
        .add_assistant_message_with_tool_calls_and_reasoning("", requests, None, None, &[]);
    for item in rejected {
        let redacted_args =
            project_and_redact_proposal_arguments(&item.call.arguments, adapter.as_ref());
        emit(Event::ToolCallStarted {
            title: None,
            id: item.call.id.clone(),
            name: item.call.name.clone(),
            audit: None,
        })
        .await;
        emit(Event::ToolCallCompleted {
            presentation: None,
            id: item.call.id.clone(),
            name: Some(item.call.name.clone()),
            success: Some(false),
            result_preview: tool_result_preview(&item.payload),
            audit: None,
        })
        .await;
        state.machine.record_tool_call_with_audit(
            &item.call.name,
            redacted_args,
            item.payload.clone(),
            false,
            None,
        );
        state
            .machine
            .add_tool_message(&item.call.id, &item.call.name, item.payload);
    }
}

/// Flush taint and emit synthetic assistant `ToolRequest`s on Tape when execution reaches
/// staged `codemode` proposals whose requests have not yet been appended to Tape.
pub(super) async fn prepare_staged_proposal_boundary(
    state: &mut RuntimeLoopState,
    remaining: &[NormalizedToolCall],
) -> Result<()> {
    let Some(first) = remaining.first() else {
        return Ok(());
    };
    if !is_staged_codemode_proposal(first) || tape_has_tool_request(&state.machine, &first.id) {
        return Ok(());
    }
    // Strict Taint-Flush-Before-Dispatch barrier: flush every taint provenance observed
    // during `codemode` or any sibling tool call before authorizing staged proposals.
    if state.machine.is_context_tainted() {
        state.machine.flush_recorder().await?;
    }
    let adapter = state_projection_adapter(state);
    let requests: Vec<ToolRequest> = remaining
        .iter()
        .take_while(|call| {
            is_staged_codemode_proposal(call) && !tape_has_tool_request(&state.machine, &call.id)
        })
        .map(|call| redacted_synthetic_tool_request(call, adapter.as_ref()))
        .collect();
    if !requests.is_empty() {
        state
            .machine
            .add_assistant_message_with_tool_calls_and_reasoning("", requests, None, None, &[]);
    }
    Ok(())
}

/// Prepare a deferred `codemode` MCP proposal or revalidate an already-prepared MCP effect
/// inside the per-tool budget/cancellation wrapper.
///
/// When `cancel` fires because of a task-budget stop (`!task_cancel.is_cancelled()`), the
/// caller keeps the `Pending` entry in `McpInbox` so approving the budget extension replays
/// the batch and revalidates live grants and `schema_revision`. When `task_cancel` fires,
/// the caller discards the entry and cancels the turn cleanly.
pub(super) async fn resolve_or_validate_mcp_pending<E, F>(
    state: &mut RuntimeLoopState,
    tool_call: &NormalizedToolCall,
    pending: &mut Pending,
    cancel: &CancellationToken,
    task_cancel: &CancellationToken,
    emit: &mut E,
) -> Result<McpPendingResolution>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    if cancel.is_cancelled() {
        return handle_mcp_pending_cancelled(state, task_cancel, emit).await;
    }
    match &pending.effect {
        PendingEffect::Prepared(effect) => {
            let validated = tokio::select! {
                biased;
                () = cancel.cancelled() => None,
                result = effect.validate() => Some(result),
            };
            match validated {
                None => handle_mcp_pending_cancelled(state, task_cancel, emit).await,
                Some(Ok(())) => Ok(McpPendingResolution::Ready(effect.capability())),
                Some(Err(err)) => Err(err),
            }
        }
        PendingEffect::Deferred(deferred) => {
            let prepared = tokio::select! {
                biased;
                () = cancel.cancelled() => None,
                result = deferred.port.prepare_effect(
                    &deferred.server,
                    &deferred.tool,
                    &deferred.schema_revision,
                    deferred.arguments.clone(),
                ) => Some(result),
            };
            match prepared {
                None => handle_mcp_pending_cancelled(state, task_cancel, emit).await,
                Some(Ok(effect)) => {
                    let capability = effect.capability();
                    pending.effect = PendingEffect::Prepared(effect);
                    Ok(McpPendingResolution::Ready(capability))
                }
                Some(Err(err)) => {
                    let payload = json!({
                        "success": false,
                        "error_code": err.error_code(),
                        "error": err.to_string(),
                        "server": deferred.server,
                        "tool": deferred.tool,
                    });
                    emit(Event::ToolCallStarted {
                        title: None,
                        id: tool_call.id.clone(),
                        name: tool_call.name.clone(),
                        audit: None,
                    })
                    .await;
                    emit(Event::ToolCallCompleted {
                        presentation: None,
                        id: tool_call.id.clone(),
                        name: Some(tool_call.name.clone()),
                        success: Some(false),
                        result_preview: tool_result_preview(&payload),
                        audit: None,
                    })
                    .await;
                    let adapter = state_projection_adapter(state);
                    let redacted_args = project_and_redact_proposal_arguments(
                        &tool_call.arguments,
                        adapter.as_ref(),
                    );
                    state.machine.record_tool_call_with_audit(
                        &tool_call.name,
                        redacted_args,
                        payload.clone(),
                        false,
                        None,
                    );
                    state
                        .machine
                        .add_tool_message(&tool_call.id, &tool_call.name, payload);
                    Ok(McpPendingResolution::Rejected)
                }
            }
        }
    }
}

async fn handle_mcp_pending_cancelled<E, F>(
    state: &mut RuntimeLoopState,
    task_cancel: &CancellationToken,
    emit: &mut E,
) -> Result<McpPendingResolution>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    if task_cancel.is_cancelled() {
        if !state.machine.submission_was_cancelled() {
            crate::runtime::turn_support::check_turn_cancelled(
                &mut state.machine,
                &state.environment.agent_files(),
                &state.environment.host_mount_requests(),
                emit,
                task_cancel,
            )
            .await?;
        }
        Ok(McpPendingResolution::Cancelled {
            discard_pending: true,
        })
    } else {
        Ok(McpPendingResolution::Cancelled {
            discard_pending: false,
        })
    }
}

fn discard_staged_mcp_effects(state: &RuntimeLoopState, staged: &[NormalizedToolCall]) {
    for call in staged {
        if mcp_file::is_call(call) {
            state.environment.mcp_inbox.discard(&call.id);
        }
    }
}

pub(super) fn cleanup_cancelled_batch_calls(
    state: &mut RuntimeLoopState,
    remaining: &[NormalizedToolCall],
) {
    cleanup_unsettled_batch_calls(
        state,
        remaining,
        json!({
            "success": false,
            "status": "cancelled",
            "error": "Proposal execution ended before completion.",
        }),
    );
}

pub(in crate::runtime) fn split_unstamped_proposals<'a>(
    machine: &AgentMachine,
    trailing: &'a [NormalizedToolCall],
) -> (&'a [NormalizedToolCall], &'a [NormalizedToolCall]) {
    let split_at = trailing
        .iter()
        .position(|call| {
            is_staged_codemode_proposal(call) && !tape_has_tool_request(machine, &call.id)
        })
        .unwrap_or(trailing.len());
    trailing.split_at(split_at)
}

fn redact_skipped_proposal_calls(
    calls: &[NormalizedToolCall],
    adapter: Option<&Arc<dyn crate::tools::ToolExecutionAdapter>>,
) -> Vec<NormalizedToolCall> {
    calls
        .iter()
        .map(|call| {
            if is_staged_codemode_proposal(call) {
                NormalizedToolCall {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: project_and_redact_proposal_arguments(&call.arguments, adapter),
                }
            } else {
                call.clone()
            }
        })
        .collect()
}

#[allow(
    clippy::too_many_arguments,
    reason = "steering handler keeps writer, cancel, broker, trailing calls, and deferred rejections explicit"
)]
pub(super) async fn handle_batch_steering<E, F>(
    state: &mut RuntimeLoopState,
    writer: &NamespaceTapeWriter,
    cancel: &CancellationToken,
    steering_broker: Option<&TurnInputBroker>,
    remaining: &[NormalizedToolCall],
    deferred_rejected: &mut Vec<RejectedProposalCall>,
    emit: &mut E,
) -> Result<bool>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    let (stamped_remaining, unstamped_proposals) =
        split_unstamped_proposals(&state.machine, remaining);
    let adapter = state_projection_adapter(state);
    let redacted_stamped = redact_skipped_proposal_calls(stamped_remaining, adapter.as_ref());
    if !handle_queued_steering_inputs(
        &mut state.machine,
        &state.environment,
        writer,
        cancel,
        &redacted_stamped,
        steering_broker,
        emit,
    )
    .await?
    {
        return Ok(false);
    }
    let rejected = std::mem::take(deferred_rejected);
    if !unstamped_proposals.is_empty() || !rejected.is_empty() {
        record_skipped_staged_calls_due_to_steering(state, unstamped_proposals, rejected, emit)
            .await;
    }
    Ok(true)
}

pub(super) async fn handle_batch_pause_turn<E, F>(
    state: &mut RuntimeLoopState,
    calls: &[NormalizedToolCall],
    idx: usize,
    deferred_rejected: Vec<RejectedProposalCall>,
    emit: &mut E,
) where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    let Some(pending) = state.machine.pending_confirmation() else {
        return;
    };
    if replays_tool_calls(&pending.checkpoint_type) {
        retain_and_persist_pause_batch(state, &calls[idx..]).await;
        return;
    }
    let trailing = calls.get(idx + 1..).unwrap_or(&[]);
    if trailing.is_empty() && deferred_rejected.is_empty() {
        return;
    }
    let (stamped_trailing, unstamped_proposals) =
        split_unstamped_proposals(&state.machine, trailing);
    let adapter = state_projection_adapter(state);
    let redacted_stamped = redact_skipped_proposal_calls(stamped_trailing, adapter.as_ref());
    if pending.checkpoint_type == crate::approval::SERVICE_ACTIVATION_CHECKPOINT_TYPE {
        if !redacted_stamped.is_empty() {
            crate::runtime::service_activation_tool::record_skipped_trailing_tool_calls(
                &mut state.machine,
                &redacted_stamped,
                emit,
            )
            .await;
        }
    } else if pending.checkpoint_type == crate::approval::PACKAGE_STAGE_CHECKPOINT_TYPE {
        if !redacted_stamped.is_empty() {
            crate::runtime::package_control_tool::record_skipped_trailing_tool_calls(
                &mut state.machine,
                &redacted_stamped,
                emit,
            )
            .await;
        }
    } else {
        return;
    }
    if !unstamped_proposals.is_empty() || !deferred_rejected.is_empty() {
        record_skipped_staged_calls_due_to_steering(
            state,
            unstamped_proposals,
            deferred_rejected,
            emit,
        )
        .await;
    }
}

pub(super) fn cleanup_unsettled_batch_calls(
    state: &mut RuntimeLoopState,
    remaining: &[NormalizedToolCall],
    fallback_payload: Value,
) {
    discard_staged_mcp_effects(state, remaining);
    for call in remaining {
        if is_staged_codemode_proposal(call)
            && tape_has_tool_request(&state.machine, &call.id)
            && state.machine.tool_payload_by_call_id(&call.id).is_none()
        {
            state
                .machine
                .add_tool_message(&call.id, &call.name, fallback_payload.clone());
        }
    }
}

/// Record explicit skipped outcomes on Tape (and discard `McpInbox` entries) for staged
/// proposals whose synthetic `ToolRequest`s have not yet been emitted when queued steering
/// or a non-replaying pause interrupts an earlier call in the same batch.
pub(super) async fn record_skipped_staged_calls_due_to_steering<E, F>(
    state: &mut RuntimeLoopState,
    staged: &[NormalizedToolCall],
    rejected: Vec<RejectedProposalCall>,
    emit: &mut E,
) where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    discard_staged_mcp_effects(state, staged);
    let mut skipped_calls: Vec<NormalizedToolCall> = staged.to_vec();
    skipped_calls.extend(rejected.into_iter().map(|item| item.call));
    if skipped_calls.is_empty() {
        return;
    }
    let adapter = state_projection_adapter(state);
    let requests = skipped_calls
        .iter()
        .map(|call| redacted_synthetic_tool_request(call, adapter.as_ref()))
        .collect();
    state
        .machine
        .add_assistant_message_with_tool_calls_and_reasoning("", requests, None, None, &[]);
    let payload = json!({
        "status": "skipped_due_to_steering",
        "error": "Skipped due to queued user steering input.",
    });
    for call in skipped_calls {
        let redacted_args =
            project_and_redact_proposal_arguments(&call.arguments, adapter.as_ref());
        emit(Event::ToolCallStarted {
            title: None,
            id: call.id.clone(),
            name: call.name.clone(),
            audit: None,
        })
        .await;
        emit(Event::ToolCallCompleted {
            presentation: None,
            id: call.id.clone(),
            name: Some(call.name.clone()),
            success: Some(false),
            result_preview: tool_result_preview(&payload),
            audit: None,
        })
        .await;
        state
            .machine
            .record_tool_call(&call.name, redacted_args, payload.clone(), false);
        state
            .machine
            .add_tool_message(&call.id, &call.name, payload.clone());
    }
}

/// Retain a paused tool batch in memory and persist `pending_tool_replay_batch_v1` durably
/// when all remaining calls are file proposals (`edit_file` / `write_file`).
pub(super) async fn retain_and_persist_pause_batch(
    state: &mut RuntimeLoopState,
    remaining_calls: &[NormalizedToolCall],
) {
    if let Some(pending) = state.machine.pending_confirmation()
        && replays_tool_calls(&pending.checkpoint_type)
    {
        let batch = PendingToolReplayBatch {
            tool_calls: remaining_calls.to_vec(),
            resume_with_generation: true,
        };
        state.machine.set_tool_replay_batch(
            pending.checkpoint_id.clone(),
            batch.tool_calls.clone(),
            batch.resume_with_generation,
        );
        state
            .machine
            .persist_pending_tool_replay_batch(pending, batch)
            .await;
    }
}

/// Republish a recovered durable file-proposal replay wait into the new Process's AgentFS.
///
/// Mirrors `task_budget::publish_wait`: live waits retain their ID, non-file or MCP calls
/// fail closed, and only one pending interaction is published at a time.
pub(crate) async fn publish_pending_tool_replay_wait(
    state: &mut RuntimeLoopState,
) -> Result<Option<String>> {
    let Some(wait) = state.machine.pending_tool_replay_wait.clone() else {
        return Ok(None);
    };
    if state
        .machine
        .pending_confirmation()
        .is_some_and(|pending| pending.checkpoint_id == wait.checkpoint.checkpoint_id)
    {
        return Ok(None);
    }
    if state.machine.has_pending_interaction() {
        state
            .machine
            .clear_pending_tool_replay_wait(Some(&wait.checkpoint.checkpoint_id), "superseded");
        if let Err(error) = state.machine.flush_recorder().await {
            tracing::warn!(%error, "Failed to flush superseded pending_tool_replay_batch_v1 event");
        }
        return Ok(None);
    }
    anyhow::ensure!(
        is_durable_file_replay_batch(&wait.checkpoint, &wait.batch),
        "recovered pending_tool_replay_batch_v1 is not a valid file proposal batch"
    );
    let request_id = state
        .agent_files()
        .write_confirmation_request(&wait.checkpoint)
        .await?;
    state
        .machine
        .set_confirmation_for_request(request_id.clone(), wait.checkpoint.clone());
    state.machine.set_tool_replay_batch(
        wait.checkpoint.checkpoint_id,
        wait.batch.tool_calls,
        wait.batch.resume_with_generation,
    );
    state.machine.set_turn_activity(TurnActivityState::Paused);
    crate::runtime::ui_surfaces::paused(&state.agent_files(), Some(&state.machine)).await?;
    Ok(Some(request_id))
}
