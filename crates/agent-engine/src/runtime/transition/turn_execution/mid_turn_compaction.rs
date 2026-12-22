//! Turn-bounded context compaction helpers for generation transitions.

use alan_agent_protocol::{CompactionOutcome, Event};
use anyhow::Result;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::runtime::compaction::{CompactionRequest, maybe_compact_context_with_cancel};

use super::{RuntimeLoopState, compaction_runtime};

pub(super) struct TimedCompactionResult {
    pub(super) result: Result<CompactionOutcome>,
    pub(super) timed_out: bool,
}

pub(super) async fn bounded_output_tokens<E, F>(
    window: u32,
    input: usize,
    limit: u32,
    emit: &mut E,
) -> Result<u32>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    if window == 0 {
        return Ok(limit);
    }
    let remaining = (window as usize).saturating_sub(input);
    if remaining > 0 {
        return Ok(limit.min(remaining as u32));
    }
    let message = format!(
        "stream_error:context_length_exceeded: Estimated input ({input} tokens) fills the active context window ({window}). Shorten the input, try /compact or select a larger model."
    );
    emit(Event::Error {
        message: message.clone(),
        recoverable: true,
    })
    .await;
    anyhow::bail!(message)
}

pub(super) fn estimate_runtime_system_instruction_tokens(instruction: &str) -> usize {
    crate::tape::estimate_text_tokens(instruction).saturating_add(1)
}

pub(super) fn estimate_request_prompt_overhead_tokens(
    turn_recall_bundle: Option<&str>,
    pending_schema_instruction: Option<&str>,
    directory_instruction: Option<&str>,
    service_activation_instruction: Option<&str>,
) -> usize {
    turn_recall_bundle
        .into_iter()
        .chain(pending_schema_instruction)
        .chain(directory_instruction)
        .chain(service_activation_instruction)
        .map(estimate_runtime_system_instruction_tokens)
        .sum()
}

pub(super) fn estimate_pending_turn_prompt_tokens(
    pending_user_input: Option<&[crate::tape::ContentPart]>,
    turn_recall_bundle: Option<&str>,
    directory_instruction: Option<&str>,
    service_activation_instruction: Option<&str>,
) -> usize {
    pending_user_input
        .map(crate::tape::estimate_user_message_tokens)
        .unwrap_or(0)
        .saturating_add(estimate_request_prompt_overhead_tokens(
            turn_recall_bundle,
            None,
            directory_instruction,
            service_activation_instruction,
        ))
}

pub(super) fn should_skip_auto_compaction_for_responses_continuation(
    _state: &mut RuntimeLoopState,
) -> bool {
    false
}

pub(super) async fn maybe_compact_context_with_turn_timeout<E, F>(
    state: &mut RuntimeLoopState,
    emit: &mut E,
    request: &CompactionRequest,
    parent_cancel: &CancellationToken,
) -> TimedCompactionResult
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    let compaction_cancel = parent_cancel.child_token();
    // Large checkpoints can require the same prefill as a normal generation.
    // Honor the configured request deadline (zero disables it) and always
    // propagate explicit cancellation to the in-flight namespace request.
    let seconds = state.runtime_config.llm_request_timeout_secs;
    let timeout = tokio::time::sleep(std::time::Duration::from_secs(seconds));
    tokio::pin!(timeout);
    let runtime = compaction_runtime(state);
    let compaction = maybe_compact_context_with_cancel(
        runtime,
        emit,
        request,
        &compaction_cancel,
        parent_cancel,
    );
    tokio::pin!(compaction);

    tokio::select! {
        result = &mut compaction => TimedCompactionResult {
            result,
            timed_out: false,
        },
        _ = parent_cancel.cancelled() => {
            compaction_cancel.cancel();
            TimedCompactionResult {
                result: compaction.await,
                timed_out: false,
            }
        }
        _ = &mut timeout, if seconds != 0 => {
            compaction_cancel.cancel();
            TimedCompactionResult {
                result: compaction.await,
                timed_out: true,
            }
        }
    }
}

pub(super) async fn maybe_compact_mid_turn_if_needed<E, F>(
    state: &mut RuntimeLoopState,
    emit: &mut E,
    cancel: &CancellationToken,
    additional_prompt_tokens: usize,
    system: &str,
    tools: &[crate::llm::ToolDefinition],
) -> Result<()>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    if should_skip_auto_compaction_for_responses_continuation(state) {
        return Ok(());
    }

    let (provider, model) = state.active_provider_and_model();
    let active_response_schema = state
        .machine
        .active_turn_response_schema()
        .or(state.runtime_config.response_schema.as_ref());
    let estimated_prompt_tokens = state.machine.calibrated_prompt_tokens(
        Some(provider.as_str()),
        Some(model.as_str()),
        Some(system),
        Some(tools),
        Some(active_response_schema),
        additional_prompt_tokens,
    );
    let context_window_tokens = state.context_window_tokens() as usize;
    if !state
        .machine
        .can_auto_mid_turn_compact(estimated_prompt_tokens, context_window_tokens)
    {
        return Ok(());
    }

    let compaction_request = CompactionRequest::automatic_mid_turn()
        .with_additional_prompt_tokens(additional_prompt_tokens)
        .with_calibrated_prompt_tokens(estimated_prompt_tokens);
    let compaction =
        maybe_compact_context_with_turn_timeout(state, emit, &compaction_request, cancel).await;
    match compaction.result {
        Ok(CompactionOutcome::Applied(outcome)) => {
            state
                .machine
                .record_auto_mid_turn_compaction(outcome.output_prompt_tokens);
        }
        Ok(CompactionOutcome::Skipped(_)) => {}
        Ok(CompactionOutcome::Failed(_)) => {}
        Err(e) if compaction.timed_out => {
            debug!(error = %e, "Mid-turn context compaction stopped after timeout cancellation");
        }
        Err(e) => {
            warn!(error = %e, "Mid-turn context compaction failed");
        }
    }
    if compaction.timed_out {
        warn!("Mid-turn context compaction reached the request deadline");
    }

    Ok(())
}
