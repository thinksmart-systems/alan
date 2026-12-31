//! File writes are governed tool calls, never model prompts or shell commands.
use super::*;
use crate::runtime::mcp::inbox::Pending;
pub(super) use crate::runtime::mcp::inbox::is_call;
use alan_agent_protocol::{ContentPart, InputIntent, InputMode, ToolDecisionAudit};
use anyhow::ensure;
use serde_json::json;

pub(super) async fn handle<E, F>(
    state: &mut RuntimeLoopState,
    submission: &Submission,
    emit: &mut E,
    cancel: &CancellationToken,
) -> Result<bool>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    let Op::Input { parts, mode } = &submission.op else {
        return Ok(false);
    };
    let [ContentPart::Structured { data }] = parts.as_slice() else {
        return Ok(false);
    };
    let Some(id) = data.get("mcp2fs_v1") else {
        return Ok(false);
    };
    ensure!(
        submission.intent == InputIntent::ForceAgent
            && *mode == InputMode::FollowUp
            && id.as_str() == Some(submission.id.as_str())
            && data.as_object().is_some_and(|o| o.len() == 1)
            && !state.machine.has_pending_interaction()
            && !cancel.is_cancelled(),
        "invalid or busy MCP target"
    );
    let inbox = state.environment.mcp_inbox.clone();
    let (name, arguments) = inbox.start(&submission.id)?;
    let call = NormalizedToolCall {
        id: submission.id.clone(),
        name,
        arguments,
    };
    let files = state.agent_files();
    let body = format!("MCP · {}", call.name);
    let writer = files.begin_tape_generation().await?;
    let recorded = writer
        .append_input_record(
            &body,
            Some(&submission.id),
            &[],
            Some(submission.intent),
            submission.input_source,
        )
        .await;
    let closed = writer.finish().await;
    recorded.and(closed)?;
    crate::runtime::ui_surfaces::turn_started(&files).await?;
    state
        .machine
        .add_user_message_parts(vec![ContentPart::text(body)]);
    state
        .machine
        .add_assistant_message_with_tool_calls_and_reasoning(
            "",
            vec![crate::tape::ToolRequest {
                id: call.id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            }],
            None,
            None,
            &[],
        );
    state.machine.set_turn_activity(TurnActivityState::Running);
    let result = orchestrate_tool_call(
        &mut ToolLoopGuard::new(None, 1),
        state,
        &call,
        ToolOrchestratorInputs {
            explicit_command: false,
            cancel,
            steering_broker: None,
        },
        false,
        false,
        None,
        emit,
    )
    .await;
    match result {
        Ok(ToolOrchestratorOutcome::PauseTurn) => {
            explicit_command::retain_pending_tool_batch(state, std::slice::from_ref(&call));
            state.machine.set_turn_activity(TurnActivityState::Paused);
            return Ok(true);
        }
        Err(error) => {
            if let Some(exhausted) =
                error.downcast_ref::<crate::agent_machine::task_budget::Exhausted>()
            {
                let paused = crate::runtime::task_budget::pause_tool_batch(
                    state,
                    exhausted,
                    std::slice::from_ref(&call),
                    false,
                    emit,
                )
                .await?;
                if paused {
                    state.machine.set_turn_activity(TurnActivityState::Paused);
                } else {
                    inbox.discard(&call.id);
                    state.machine.set_turn_activity(TurnActivityState::Idle);
                    if state.machine.tool_payload_by_call_id(&call.id).is_none() {
                        state.machine.add_tool_message(
                            &call.id,
                            &call.name,
                            json!({"success":false,"status":"unconfirmed"}),
                        );
                    }
                }
                return Ok(true);
            }
            inbox.discard(&call.id);
            state.machine.set_turn_activity(TurnActivityState::Idle);
            if state.machine.tool_payload_by_call_id(&call.id).is_none() {
                state.machine.add_tool_message(
                    &call.id,
                    &call.name,
                    json!({"success":false,"status":"unconfirmed"}),
                );
            }
            return Err(error);
        }
        Ok(_) => {
            inbox.discard(&call.id);
            state.machine.set_turn_activity(TurnActivityState::Idle);
            if state.machine.tool_payload_by_call_id(&call.id).is_none() {
                state.machine.add_tool_message(
                    &call.id,
                    &call.name,
                    json!({"success":false,"status":"unconfirmed"}),
                );
            }
        }
    }
    crate::runtime::ui_surfaces::turn_completed(&files, false).await?;
    emit(Event::TurnCompleted { summary: None }).await;
    Ok(true)
}

pub(super) async fn dispatch<E, F>(
    state: &mut RuntimeLoopState,
    call: &NormalizedToolCall,
    p: Pending,
    audit: Option<ToolDecisionAudit>,
    cancel: &CancellationToken,
    emit: &mut E,
) -> Result<ToolOrchestratorOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    emit(Event::ToolCallStarted {
        title: None,
        id: call.id.clone(),
        name: call.name.clone(),
        audit: audit.clone(),
    })
    .await;
    let effect = p.into_prepared()?;
    let capability = effect.capability();
    let outcome = tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        result = effect.dispatch() => Some(result),
    };
    let result = match outcome {
        Some(Ok(ok)) => Some(ok),
        Some(Err(error)) => {
            if let Some((duration, reason)) = crate::retry::rate_limit_backoff(&error) {
                state
                    .environment
                    .async_workstreams()
                    .record_rate_limit_backoff(duration, reason);
            }
            None
        }
        None => None,
    };
    let payload = json!({"success":result==Some(true),"status":match result {
        Some(true)=>"succeeded",Some(false)=>"failed",None=>"unconfirmed"
    }});
    let adapter = state
        .tool_execution()
        .execution_binding()
        .and_then(|binding| binding.adapter());
    let recorded_arguments = codemode_proposals::project_and_redact_proposal_arguments(
        &call.arguments,
        adapter.as_ref(),
    );
    state.machine.record_tool_call_with_audit(
        &call.name,
        recorded_arguments,
        payload.clone(),
        result == Some(true),
        audit.clone(),
    );
    state
        .machine
        .add_tool_message(&call.id, &call.name, payload.clone());
    if result.is_some()
        && let Some(provenance) =
            crate::policy::classify_taint_ingestion(&call.name, &call.arguments, capability, None)
    {
        state.machine.mark_context_tainted_durable(provenance).await;
    }
    emit(Event::ToolCallCompleted {
        presentation: None,
        id: call.id.clone(),
        name: Some(call.name.clone()),
        success: result,
        result_preview: crate::runtime::turn_support::tool_result_preview(&payload),
        audit,
    })
    .await;
    Ok(ToolOrchestratorOutcome::ContinueToolBatch {
        refresh_context: false,
    })
}
