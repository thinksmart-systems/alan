use alan_agent_protocol::{Event, ToolCapability, ToolDecisionAudit};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::info;

use crate::{
    agent_machine::NormalizedToolCall,
    approval::{
        EFFECT_REPLAY_CHECKPOINT_PREFIX, EFFECT_REPLAY_CHECKPOINT_TYPE, PendingConfirmation,
        append_skill_permission_hints, runtime_confirmation_yield_payload,
    },
    evidence::{
        payload_needs_projection, project_evidence_payload, redact_evidence_payload,
        redaction_markers_in_text,
    },
};

use super::{
    tool_effect_lifecycle::{ToolEffectLifecycle, ToolEffectPlan},
    transition::{
        NamespaceAgentFiles, NamespaceToolActionEvidence, NamespaceToolActionOutput,
        NamespaceToolExecution, NamespaceToolProcessError,
    },
    turn_support::{check_turn_cancelled, tool_result_preview},
};

mod runtime_inputs;

pub(super) use runtime_inputs::ToolExecutionRuntime;

pub(super) struct ToolExecutionRequest<'a> {
    pub(super) tool_call: &'a NormalizedToolCall,
    pub(super) tool_arguments: &'a Value,
    pub(super) tool_timeout_secs: usize,
    pub(super) tool_capability: ToolCapability,
    pub(super) current_tool_cwd: Option<&'a std::path::Path>,
    pub(super) tool_audit: Option<ToolDecisionAudit>,
    pub(super) approval: &'static str,
    pub(super) allow_approved_unknown_effect_execution: bool,
    pub(super) cancel: &'a CancellationToken,
    pub(super) task_cancel: &'a CancellationToken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolExecutionOutcome {
    Completed,
    PauseTurn,
    EndTurn,
}

pub(super) async fn execute_allowed_tool_call<E, F>(
    runtime: ToolExecutionRuntime<'_>,
    request: ToolExecutionRequest<'_>,
    emit: &mut E,
) -> Result<ToolExecutionOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    let ToolExecutionRequest {
        tool_call,
        tool_arguments,
        tool_timeout_secs,
        tool_capability,
        current_tool_cwd,
        tool_audit,
        approval,
        allow_approved_unknown_effect_execution,
        cancel,
        task_cancel,
    } = request;
    let projection_adapter = runtime
        .tool_execution
        .execution_binding()
        .and_then(|binding| binding.adapter());
    let is_codemode_proposal =
        super::transition::codemode_proposals::is_staged_codemode_proposal(tool_call);
    let redact_proposal_value = |payload: &Value| -> Value {
        if is_codemode_proposal {
            super::transition::codemode_proposals::project_and_redact_proposal_arguments(
                payload,
                projection_adapter.as_ref(),
            )
        } else {
            payload.clone()
        }
    };
    let recorded_arguments = redact_proposal_value(tool_arguments);

    let effect_lifecycle = ToolEffectLifecycle::for_call(
        runtime.machine,
        &runtime.process_path,
        tool_call.id.clone(),
        tool_call.name.clone(),
        tool_arguments,
        tool_capability,
    );
    let effect_plan = effect_lifecycle
        .as_ref()
        .map(|effect| effect.plan(runtime.machine, allow_approved_unknown_effect_execution));

    if matches!(effect_plan.as_ref(), Some(ToolEffectPlan::ConfirmUnknown))
        && let Some(effect) = effect_lifecycle.as_ref()
    {
        let escalation_reason =
            "Previous side effect attempt has unknown status; explicit confirmation required";
        effect.record_unknown_confirmation(runtime.machine, escalation_reason);

        let pending = PendingConfirmation {
            checkpoint_id: format!("{EFFECT_REPLAY_CHECKPOINT_PREFIX}{}", tool_call.id),
            checkpoint_type: EFFECT_REPLAY_CHECKPOINT_TYPE.to_string(),
            summary: "Potential duplicate side effect requires confirmation".to_string(),
            details: append_skill_permission_hints(
                json!({
                    "reason": escalation_reason,
                    "effect_status": "unknown",
                    "effect_type": effect.effect_type(),
                    "idempotency_key": effect.idempotency_key(),
                    "request_fingerprint": effect.request_fingerprint(),
                    "replay_tool_call": {
                        "call_id": tool_call.id,
                        "tool_name": tool_call.name,
                        "arguments": recorded_arguments,
                    }
                }),
                runtime.machine.active_skills(),
            ),
            options: vec!["approve".to_string(), "reject".to_string()],
        };
        let request_id = runtime
            .agent_files
            .write_confirmation_request(&pending)
            .await?;
        runtime.machine.record_tool_call_with_audit(
            &tool_call.name,
            recorded_arguments,
            json!({
                "status": "escalation_required",
                "reason": escalation_reason,
                "idempotency_key": effect.idempotency_key(),
                "effect_status": "unknown",
                "request_id": request_id.clone()
            }),
            true,
            tool_audit.clone(),
        );
        runtime
            .machine
            .set_confirmation_for_request(request_id.clone(), pending.clone());
        super::ui_surfaces::paused(&runtime.agent_files, Some(runtime.machine)).await?;
        emit(Event::Yield {
            request_id,
            kind: alan_agent_protocol::YieldKind::Confirmation,
            payload: serde_json::to_value(runtime_confirmation_yield_payload(&pending))
                .unwrap_or_else(|_| json!({})),
        })
        .await;
        return Ok(ToolExecutionOutcome::PauseTurn);
    }

    emit(Event::ToolCallStarted {
        title: super::tool_presentation::tool_title(&tool_call.name, &recorded_arguments),
        id: tool_call.id.clone(),
        name: tool_call.name.clone(),
        audit: tool_audit.clone(),
    })
    .await;

    if let Some(ToolEffectPlan::Replay {
        success,
        payload: replay_payload,
    }) = effect_plan
    {
        let dedupe_reason = "Matching terminal receipt found; skipped physical execution";
        let recorded_replay = redact_proposal_value(&replay_payload);
        emit(Event::ToolCallCompleted {
            presentation: None,
            id: tool_call.id.clone(),
            name: Some(tool_call.name.clone()),
            success: Some(success),
            result_preview: tool_result_preview(&recorded_replay),
            audit: tool_audit.clone(),
        })
        .await;
        runtime.machine.record_tool_call_with_audit(
            &tool_call.name,
            recorded_arguments,
            recorded_replay.clone(),
            success,
            tool_audit,
        );
        runtime
            .machine
            .add_tool_message(&tool_call.id, &tool_call.name, recorded_replay);
        record_taint_if_ingested(
            runtime.machine,
            &runtime.agent_files,
            &tool_call.name,
            tool_arguments,
            tool_capability,
            current_tool_cwd,
            success,
            Some(&replay_payload),
            &[],
            &[],
            runtime.async_workstreams.as_ref(),
        )
        .await;
        if let Some(effect) = effect_lifecycle.as_ref() {
            effect.commit_replay(runtime.machine, dedupe_reason);
        }
        return Ok(ToolExecutionOutcome::Completed);
    }

    let effect_start = if let Some(effect) = effect_lifecycle.as_ref() {
        effect.record_execute_decision(runtime.machine, "No applied effect record found");
        match effect.begin(runtime.machine).await {
            Ok(record) => Some(record),
            Err(failure) => {
                emit(Event::Error {
                    message: failure.message.clone(),
                    recoverable: true,
                })
                .await;
                emit(Event::ToolCallCompleted {
                    presentation: None,
                    id: tool_call.id.clone(),
                    name: Some(tool_call.name.clone()),
                    success: Some(false),
                    result_preview: tool_result_preview(&failure.payload),
                    audit: tool_audit.clone(),
                })
                .await;
                runtime.machine.record_tool_call_with_audit(
                    &tool_call.name,
                    recorded_arguments,
                    failure.payload.clone(),
                    false,
                    tool_audit,
                );
                runtime
                    .machine
                    .add_tool_message(&tool_call.id, &tool_call.name, failure.payload);
                return Ok(ToolExecutionOutcome::Completed);
            }
        }
    } else {
        None
    };

    let tool_start = Instant::now();
    runtime
        .tool_execution
        .update_context_taint(runtime.machine.context_taint());
    let tool_result = execute_tool_effect(
        runtime.tool_execution,
        &tool_call.name,
        NamespaceToolActionEvidence {
            call_id: &tool_call.id,
            approval,
            arguments: tool_arguments,
            submission_id: runtime.machine.current_submission_id(),
            capability: tool_capability,
            current_cwd: current_tool_cwd,
        },
        tool_arguments.clone(),
        cancel,
        tool_timeout_secs,
    )
    .await;
    // A spawned Process can have effects even when its result cannot be observed.
    // Record bounded uncertainty before cancellation may reset transition state.
    if let Err(error) = &tool_result
        && let Some(process_error) = error.downcast_ref::<NamespaceToolProcessError>()
        && let (Some(effect), Some(started)) = (effect_lifecycle.as_ref(), effect_start.as_ref())
    {
        let recorded_error = redact_proposal_value(&tool_error_payload(error));
        effect.complete_unknown(
            runtime.machine,
            started,
            &recorded_error,
            process_error.category.reason().to_string(),
        );
        // On failure the in-memory index and initial durable checkpoint remain Unknown.
        runtime.machine.flush_recorder().await?;
    }
    if let Ok(output) = &tool_result
        && let (Some(effect), Some(started)) = (effect_lifecycle.as_ref(), effect_start.as_ref())
    {
        let success = output.payload.get("success").and_then(Value::as_bool) != Some(false);
        let recorded_value = redact_proposal_value(&output.payload);
        effect.complete(
            runtime.machine,
            started,
            &recorded_value,
            success,
            (!success).then(|| "tool reported failure in payload".to_string()),
        );
    }
    // Preserve the spawned Process before cancellation resets transition state.
    if task_cancel.is_cancelled() {
        let (payload, payload_success, observed_read_paths, observed_mcp_calls) = match &tool_result
        {
            Ok(output) => {
                let evidence_value = redact_proposal_value(&output.payload);
                (
                    Some(tool_payload_for_tape(&runtime.agent_files, &evidence_value).await),
                    output.payload.get("success").and_then(Value::as_bool) != Some(false),
                    output.observed_read_paths.as_slice(),
                    output.observed_mcp_calls.as_slice(),
                )
            }
            Err(error) => {
                if let Some(process_error) = error.downcast_ref::<NamespaceToolProcessError>() {
                    (
                        Some(redact_proposal_value(&tool_error_payload(error))),
                        false,
                        process_error.observed_read_paths.as_slice(),
                        process_error.observed_mcp_calls.as_slice(),
                    )
                } else {
                    (None, false, &[][..], &[][..])
                }
            }
        };
        if let Some(payload) = payload {
            let taint_payload = match &tool_result {
                Ok(output) => &output.payload,
                Err(_) => &payload,
            };
            runtime
                .machine
                .add_tool_message(&tool_call.id, &tool_call.name, payload.clone());
            record_taint_if_ingested(
                runtime.machine,
                &runtime.agent_files,
                &tool_call.name,
                tool_arguments,
                tool_capability,
                current_tool_cwd,
                payload_success,
                Some(taint_payload),
                observed_read_paths,
                observed_mcp_calls,
                runtime.async_workstreams.as_ref(),
            )
            .await;
        }
    }
    if task_cancel.is_cancelled()
        && check_turn_cancelled(
            runtime.machine,
            &runtime.agent_files,
            &runtime.host_mount_requests,
            emit,
            task_cancel,
        )
        .await?
    {
        return Ok(ToolExecutionOutcome::EndTurn);
    }

    match tool_result {
        Ok(ToolEffectExecutionOutput {
            payload: mut value,
            observed_read_paths,
            observed_mcp_calls,
            codemode_proposals: observed_proposals,
        }) => {
            // `Ok` is only the transport result — the Tool may report a logical
            // failure in its payload. Derive effect and completion status from it.
            let payload_success = value.get("success").and_then(Value::as_bool) != Some(false);
            if tool_call.name == "codemode"
                && payload_success
                && tool_arguments
                    .get("dispatch_proposals")
                    .and_then(Value::as_bool)
                    == Some(true)
                && let Some(out) = runtime.codemode_proposals_out
            {
                let executable_proposals = if !observed_proposals.is_empty() {
                    observed_proposals
                } else {
                    value
                        .get("proposals")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                };
                if !executable_proposals.is_empty() {
                    *out = executable_proposals;
                    if let Some(obj) = value.as_object_mut() {
                        obj.insert("dispatched".to_string(), Value::Bool(true));
                    }
                }
            }
            let evidence_value = redact_proposal_value(&value);
            let tape_value = tool_payload_for_tape(&runtime.agent_files, &evidence_value).await;
            emit(Event::ToolCallCompleted {
                presentation: super::tool_presentation::tool_presentation(
                    &tool_call.name,
                    &recorded_arguments,
                    &evidence_value,
                ),
                id: tool_call.id.clone(),
                name: Some(tool_call.name.clone()),
                success: Some(payload_success),
                result_preview: tool_result_preview(&evidence_value),
                audit: tool_audit.clone(),
            })
            .await;
            runtime.machine.record_tool_call_with_audit(
                &tool_call.name,
                recorded_arguments,
                evidence_value,
                payload_success,
                tool_audit.clone(),
            );
            runtime
                .machine
                .add_tool_message(&tool_call.id, &tool_call.name, tape_value);
            record_taint_if_ingested(
                runtime.machine,
                &runtime.agent_files,
                &tool_call.name,
                tool_arguments,
                tool_capability,
                current_tool_cwd,
                payload_success,
                Some(&value),
                &observed_read_paths,
                &observed_mcp_calls,
                runtime.async_workstreams.as_ref(),
            )
            .await;
            info!(
                tool_name = %tool_call.name,
                elapsed_ms = tool_start.elapsed().as_millis(),
                success = payload_success,
                "Tool done"
            );
            Ok(ToolExecutionOutcome::Completed)
        }
        Err(err) => {
            let observed_read_paths = err
                .downcast_ref::<NamespaceToolProcessError>()
                .map(|process_error| process_error.observed_read_paths.as_slice())
                .unwrap_or(&[]);
            let observed_mcp_calls = err
                .downcast_ref::<NamespaceToolProcessError>()
                .map(|process_error| process_error.observed_mcp_calls.as_slice())
                .unwrap_or(&[]);
            let error_payload = redact_proposal_value(&tool_error_payload(&err));
            if err.downcast_ref::<NamespaceToolProcessError>().is_none()
                && let (Some(effect), Some(effect_start)) =
                    (effect_lifecycle.as_ref(), effect_start.as_ref())
            {
                let err_reason = if is_codemode_proposal {
                    let mut text = err.to_string();
                    if let Some(adapter) = projection_adapter.as_ref() {
                        text = adapter.project_text(&text);
                    }
                    crate::evidence::redact_secret_tokens(&text)
                } else {
                    err.to_string()
                };
                effect.complete(
                    runtime.machine,
                    effect_start,
                    &error_payload,
                    false,
                    Some(err_reason),
                );
            }
            emit(Event::ToolCallCompleted {
                presentation: None,
                id: tool_call.id.clone(),
                name: Some(tool_call.name.clone()),
                success: Some(false),
                result_preview: tool_result_preview(&error_payload),
                audit: tool_audit.clone(),
            })
            .await;
            runtime.machine.record_tool_call_with_audit(
                &tool_call.name,
                recorded_arguments,
                error_payload.clone(),
                false,
                tool_audit,
            );
            runtime
                .machine
                .add_tool_message(&tool_call.id, &tool_call.name, error_payload.clone());
            record_taint_if_ingested(
                runtime.machine,
                &runtime.agent_files,
                &tool_call.name,
                tool_arguments,
                tool_capability,
                current_tool_cwd,
                false,
                Some(&error_payload),
                observed_read_paths,
                observed_mcp_calls,
                runtime.async_workstreams.as_ref(),
            )
            .await;
            info!(
                tool_name = %tool_call.name,
                elapsed_ms = tool_start.elapsed().as_millis(),
                success = false,
                error = %err,
                "Tool done"
            );
            Ok(ToolExecutionOutcome::Completed)
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "Taint ingestion inspection combines tool metadata, payload, host-observed read paths, and async registry"
)]
pub(super) fn collect_ingested_taint_provenances(
    tool_name: &str,
    tool_arguments: &Value,
    tool_capability: ToolCapability,
    current_tool_cwd: Option<&std::path::Path>,
    payload_success: bool,
    tool_payload: Option<&Value>,
    observed_read_paths: &[String],
    observed_mcp_calls: &[String],
    async_workstreams: Option<&super::async_workstreams::AsyncWorkstreamRegistry>,
) -> Vec<crate::agent_machine::TaintProvenance> {
    let mut provenances = Vec::new();
    let mut push = |provenance: crate::agent_machine::TaintProvenance| {
        if !provenances.contains(&provenance) {
            provenances.push(provenance);
        }
    };
    // Always evaluate Host-observed MCP invocations fail-closed, even when the
    // tool reported failure, threw an exception, timed out, or was cancelled.
    for mcp_call in observed_mcp_calls {
        let trimmed = mcp_call.trim();
        if !trimmed.is_empty() {
            push(crate::agent_machine::TaintProvenance::new(
                crate::agent_machine::TaintSourceKind::ThirdPartyMcp,
                trimmed,
            ));
        }
    }
    // Always evaluate Host-observed namespace reads fail-closed, even when the
    // tool reported failure, threw an exception, timed out, or was cancelled.
    for path in observed_read_paths {
        if let Some((kind, normalized)) = crate::policy::classify_untrusted_mount_path(path) {
            push(crate::agent_machine::TaintProvenance::new(kind, normalized));
        }
        if let Some(registry) = async_workstreams
            && let Some(provenance) = registry.tainted_provenance_for_path(path)
        {
            push(provenance);
        }
    }
    // Avoid false taint from static argument inspection when a local read tool
    // fails (e.g. ENOENT on an unmounted path), while keeping any Host-observed
    // reads collected above.
    if !payload_success && matches!(tool_name, "read_file" | "list_dir" | "glob" | "grep") {
        return provenances;
    }
    if let Some(provenance) = crate::policy::classify_taint_ingestion(
        tool_name,
        tool_arguments,
        tool_capability,
        current_tool_cwd,
    ) {
        push(provenance);
    }
    if let Some(payload) = tool_payload {
        for provenance in
            crate::policy::classify_taint_in_tool_payload(tool_name, payload, current_tool_cwd)
        {
            push(provenance);
        }
    }
    if let Some(registry) = async_workstreams
        && !tool_name.trim().eq_ignore_ascii_case("write_file")
    {
        for path in
            crate::policy::collect_call_absolute_paths(tool_name, tool_arguments, current_tool_cwd)
        {
            if let Some(provenance) = registry.tainted_provenance_for_path(&path) {
                push(provenance);
            }
        }
        if let Some(payload) = tool_payload {
            for path in
                crate::policy::collect_tool_payload_paths(tool_name, payload, current_tool_cwd)
            {
                if let Some(provenance) = registry.tainted_provenance_for_path(&path) {
                    push(provenance);
                }
            }
        }
    }
    provenances
}

#[allow(
    clippy::too_many_arguments,
    reason = "Taint ingestion inspection passes machine, tool call inputs, output payload, host-observed reads, and async registry directly"
)]
async fn record_taint_if_ingested(
    machine: &mut crate::agent_machine::AgentMachine,
    agent_files: &NamespaceAgentFiles,
    tool_name: &str,
    tool_arguments: &Value,
    tool_capability: ToolCapability,
    current_tool_cwd: Option<&std::path::Path>,
    payload_success: bool,
    tool_payload: Option<&Value>,
    observed_read_paths: &[String],
    observed_mcp_calls: &[String],
    async_workstreams: Option<&super::async_workstreams::AsyncWorkstreamRegistry>,
) {
    let provenances = collect_ingested_taint_provenances(
        tool_name,
        tool_arguments,
        tool_capability,
        current_tool_cwd,
        payload_success,
        tool_payload,
        observed_read_paths,
        observed_mcp_calls,
        async_workstreams,
    );
    if let (Some(first), Some(action_id), Some(registry)) = (
        provenances.first(),
        tool_payload
            .and_then(|payload| payload.get("action_id"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && !id.contains('/')),
        async_workstreams,
    ) {
        registry.record_tainted_child_evidence(
            agent_files.agent_path(),
            Some(action_id),
            None,
            first.clone(),
        );
    }
    for provenance in provenances {
        machine.mark_context_tainted_durable(provenance).await;
    }
}

fn tool_error_payload(error: &anyhow::Error) -> Value {
    let mut payload = json!({"success": false, "error": error.to_string()});
    if let Some(process_error) = error.downcast_ref::<NamespaceToolProcessError>() {
        payload["process"] = json!(format!("/proc/{}", process_error.pid));
        payload["effect_status"] = json!("unknown");
        payload["reason"] = json!(process_error.category.reason());
        if let Some(action_id) = &process_error.action_id {
            payload["action_id"] = json!(action_id);
        }
    }
    payload
}

pub(super) fn namespace_tool_payload(tool: NamespaceToolActionOutput) -> Result<Value> {
    let trimmed = tool.output.trim();
    let mut payload = if trimmed.is_empty() {
        json!({})
    } else {
        serde_json::from_str::<Value>(trimmed)
            .unwrap_or_else(|_| json!({ "output": tool.output.clone() }))
    };
    let process = format!("/proc/{}", tool.pid);
    match &mut payload {
        Value::Object(object) => {
            object
                .entry("success")
                .or_insert(Value::Bool(tool.exit_code == 0));
            object.entry("exit_code").or_insert(json!(tool.exit_code));
            object.entry("process").or_insert(json!(process));
            object.insert("action_id".to_string(), json!(tool.action_id));
        }
        other => {
            payload = json!({
                "success": tool.exit_code == 0,
                "exit_code": tool.exit_code,
                "output": other.clone(),
                "process": process,
                "action_id": tool.action_id,
            });
        }
    }
    Ok(payload)
}

pub(super) async fn tool_payload_for_tape(
    agent_files: &NamespaceAgentFiles,
    payload: &Value,
) -> Value {
    let mut redacted_payload = redact_evidence_payload(payload);
    // Preserve structured multimodal `content_parts` (e.g. image attachments
    // from read_file) without flattening them into text evidence projections.
    let preserved_content_parts = redacted_payload
        .as_object_mut()
        .and_then(|map| map.remove("content_parts"));
    if !payload_needs_projection(&redacted_payload) {
        if let (Some(parts), Some(map)) =
            (preserved_content_parts, redacted_payload.as_object_mut())
        {
            map.insert("content_parts".to_string(), parts);
        }
        return redacted_payload;
    }

    let mut projected = if let Some(action_id) = payload
        .get("action_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && !id.contains('/'))
    {
        let reference = agent_files.action_output_reference(action_id).await;
        let redactions = if let Some(reference) = reference.as_ref() {
            agent_files
                .resolve_evidence_reference(reference, None, None)
                .await
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .map(|text| redaction_markers_in_text(&text))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let fallback_reason = reference
            .is_none()
            .then(|| "reference_unresolvable".to_string());
        project_evidence_payload(&redacted_payload, reference, redactions, fallback_reason)
    } else {
        project_evidence_payload(
            &redacted_payload,
            None,
            Vec::new(),
            Some("reference_unresolvable".to_string()),
        )
    };
    if let (Some(parts), Some(map)) = (preserved_content_parts, projected.as_object_mut()) {
        map.insert("content_parts".to_string(), parts);
    }
    projected
}

pub(super) struct ToolEffectExecutionOutput {
    pub(super) payload: Value,
    pub(super) observed_read_paths: Vec<String>,
    pub(super) observed_mcp_calls: Vec<String>,
    pub(super) codemode_proposals: Vec<Value>,
}

pub(super) async fn execute_tool_effect(
    tools: NamespaceToolExecution,
    tool_name: &str,
    evidence: NamespaceToolActionEvidence<'_>,
    tool_arguments: Value,
    cancel: &CancellationToken,
    timeout_secs: usize,
) -> Result<ToolEffectExecutionOutput> {
    let executable = format!("/bin/{tool_name}");
    let arguments_doc =
        serde_json::to_string(&tool_arguments).context("serialize tool arguments")?;
    let mut tool = tools
        .run_action_with_cancel_and_timeout(
            tool_name,
            Some(evidence),
            &executable,
            [arguments_doc],
            cancel,
            timeout_secs,
        )
        .await?;
    let observed_read_paths = std::mem::take(&mut tool.observed_read_paths);
    let observed_mcp_calls = std::mem::take(&mut tool.observed_mcp_calls);
    let codemode_proposals = std::mem::take(&mut tool.codemode_proposals);
    let payload = namespace_tool_payload(tool)?;
    Ok(ToolEffectExecutionOutput {
        payload,
        observed_read_paths,
        observed_mcp_calls,
        codemode_proposals,
    })
}

#[cfg(test)]
mod tests;
