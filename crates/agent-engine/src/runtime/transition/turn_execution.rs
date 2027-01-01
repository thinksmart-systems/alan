//! Generation and Tool-loop execution owned by the accepted-submission transition.

use alan_agent_protocol::Event;
use anyhow::{Context, Result};
use std::{sync::Arc, time::Instant};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

use crate::llm::build_generation_request;
use crate::runtime::compaction::CompactionRequest;
use crate::runtime::loop_guard::ToolLoopGuard;
use crate::runtime::tool_batch::{ToolBatchOrchestratorOutcome, ToolOrchestratorInputs};
use crate::runtime::turn_input::TurnInputBroker;
use crate::runtime::turn_memory::{FinalizeTurnMemoryRequest, finalize_turn_memory_best_effort};
use crate::runtime::turn_support::{
    check_turn_cancelled, emit_task_completed_success, normalize_tool_calls,
};
use crate::runtime::virtual_tools::virtual_tool_definitions;

use super::{
    NamespaceTapeWriter, NamespaceToolExecution, NormalizedToolCall, RuntimeLoopState,
    TurnActivityState, TurnExecutionOutcome, TurnRunKind, compaction_runtime,
    orchestrate_tool_batch_internal, turn_memory_runtime,
};

// Static guidance only. User history stays in its original context, never
// interpolated into these instructions or treated as renewed authorization.
const CHECKPOINT_REVIEW: &str = "After compaction, reconcile the request with original scope and later corrections. A revised or deferred value keeps its allowed container. Before writing, verify the exact file, parent object/section (never put new keys at root when restricted to a nested container), and active value. Obey tool allowlists, verify stage requirements and exact reply format. Never replay done actions.";

mod accepted_output;
mod live_stream;
mod mid_turn_compaction;
mod namespace_generation;
mod response_schema;
mod usage_surface;

#[cfg(test)]
pub(super) use alan_agent_protocol::CompactionOutcome;
pub use response_schema::validate_response_schema;

use live_stream::LiveTurnStream;
use mid_turn_compaction::{
    bounded_output_tokens, estimate_pending_turn_prompt_tokens,
    estimate_request_prompt_overhead_tokens, maybe_compact_context_with_turn_timeout,
    maybe_compact_mid_turn_if_needed, should_skip_auto_compaction_for_responses_continuation,
};
use namespace_generation::NamespaceTurnGeneration;

fn process_directory_instruction(execution: &NamespaceToolExecution) -> Option<String> {
    let cwd = execution.default_cwd()?;
    let path = serde_json::json!(cwd.to_str()?);
    Some(format!(
        "Current selected Process directory: {path}\nResolve relative Tool paths here; historical directories may be obsolete. This selection is context, not a grant; Tools still enforce live authority."
    ))
}

fn service_activation_instruction(
    authority: Option<&Arc<dyn crate::runtime::service_activation::ServiceActivationAuthority>>,
) -> Option<String> {
    let packages = authority?.list_available_fileservers();
    crate::runtime::service_activation::render_service_activation_context(&packages)
}

async fn turn_tool_definitions(
    include_runtime_delegated_tool: bool,
    include_subagent_spawn: bool,
    include_service_activation: bool,
    include_package_control: bool,
    tool_execution: &NamespaceToolExecution,
    binding: &crate::TaskBudgetBinding,
) -> anyhow::Result<Vec<crate::llm::ToolDefinition>> {
    let tool_packages = tool_execution.discover_packages().await?;
    let mut tools = tool_packages
        .iter()
        .map(|package| package.model_definition())
        .collect::<Vec<_>>();
    if binding.is_worker() {
        // A leaf receives only the physical read tools selected at launch,
        // plus a local plan. New Root capabilities stay closed by default.
        tools.push(crate::runtime::interaction_tools::update_plan_tool_definition());
        return Ok(tools);
    }
    let coordinator = binding.coordinator().is_some();
    tools.extend(virtual_tool_definitions(
        include_runtime_delegated_tool && !coordinator,
        include_subagent_spawn && !coordinator,
        include_service_activation,
        include_package_control,
    ));
    if coordinator {
        tools.push(crate::runtime::subagent_tool::worker_tool_definition());
    }
    Ok(tools)
}

fn log_generation_failure(request_start: Instant, error: &anyhow::Error) {
    error!(
        elapsed_ms = request_start.elapsed().as_millis(),
        error = %error,
        "Namespace LLM failed"
    );
}

fn generation_error_message(error: &anyhow::Error) -> String {
    if let Some(cause) = error.downcast_ref::<crate::retry::GenerationCause>() {
        return format!("Namespace LLM request failed: {cause}");
    }
    format!("Namespace LLM request failed: {error}")
}

fn build_domain_prompt_with_skills(
    prompt_cache: &mut crate::runtime::prompt_cache::PromptAssemblyCache,
    user_input: Option<&[crate::tape::ContentPart]>,
    active_skills: Option<&[crate::skills::ActiveSkillEnvelope]>,
) -> crate::runtime::prompt_cache::PromptAssemblyResult {
    match active_skills {
        Some(active_skills) => prompt_cache.build_with_active_skills(active_skills, user_input),
        None => prompt_cache.build(user_input),
    }
}

/// Run a single agent turn
#[cfg(test)]
pub(in crate::runtime) async fn run_turn_with_cancel<E, F>(
    state: &mut RuntimeLoopState,
    turn_kind: TurnRunKind,
    user_input: Option<Vec<crate::tape::ContentPart>>,
    emit: &mut E,
    cancel: &CancellationToken,
    steering_broker: Option<&TurnInputBroker>,
) -> Result<TurnExecutionOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    let writer = state.agent_files().begin_tape_generation().await?;
    let result = run_turn_with_writer(
        state,
        turn_kind,
        user_input,
        emit,
        cancel,
        steering_broker,
        &writer,
    )
    .await;
    let closed = writer.finish().await;
    result.and_then(|outcome| closed.map(|()| outcome))
}

pub(super) async fn run_turn_with_writer<E, F>(
    state: &mut RuntimeLoopState,
    turn_kind: TurnRunKind,
    mut user_input: Option<Vec<crate::tape::ContentPart>>,
    emit: &mut E,
    cancel: &CancellationToken,
    steering_broker: Option<&TurnInputBroker>,
    writer: &super::NamespaceTapeWriter,
) -> Result<TurnExecutionOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    let context_window_tokens = state.context_window_tokens();
    if matches!(turn_kind, TurnRunKind::NewTurn) {
        state.machine.reset_auto_mid_turn_compaction_state();
        crate::runtime::ui_surfaces::turn_started(&state.agent_files())
            .await
            .context("write turn-start UI state")?;
        usage_surface::begin_turn(&state.agent_files(), u64::from(context_window_tokens)).await;
        crate::runtime::smart_approval::publish_state_system1(state).await;
        emit(Event::TurnStarted {}).await;
    } else {
        crate::runtime::ui_surfaces::resumed(&state.agent_files())
            .await
            .context("write resumed turn UI state")?;
    }

    let agent_files = state.agent_files();
    let host_mount_requests = state.environment.host_mount_requests();
    if matches!(turn_kind, TurnRunKind::NewTurn) && user_input.is_none() {
        let input = agent_files
            .read_next_input()
            .await
            .context("read next namespace agent input")?;
        user_input = Some(vec![crate::tape::ContentPart::text(input)]);
    }

    let user_input_for_skills = user_input.clone();
    if let Some(input) = user_input_for_skills
        .as_deref()
        .map(crate::tape::parts_to_text)
        .filter(|input| !input.trim().is_empty())
    {
        writer
            .append_input_record(
                &input,
                state.machine.current_submission_id(),
                state.machine.related_submission_ids(),
                None,
                state.machine.input_source(),
            )
            .await?;
    }
    let tool_execution = state.tool_execution();
    let turn_recall_bundle = if state.core_config.memory.enabled {
        let project_cwd = tool_execution
            .default_cwd()
            .map(|p| p.to_string_lossy().into_owned());
        let memory_bootstrap_section = state.prompt_cache.current_memory_bootstrap_section();
        let system1_connection = state.tool_authorization().system1_decision_connection();
        let (recall_bundle, recall_rollout_event) =
            crate::runtime::memory_recall::system1_routing::resolve_turn_recall_bundle(
                &state.core_config.memory,
                user_input_for_skills.as_deref(),
                state.machine.messages(),
                project_cwd.as_deref(),
                memory_bootstrap_section.as_deref(),
                Some(&system1_connection),
                cancel,
            )
            .await;
        if let Some(payload) = recall_rollout_event {
            state.machine.record_event(
                crate::runtime::memory_recall::system1_routing::MEMORY_RECALL_DECISION_ROLLOUT_EVENT,
                payload,
            );
        }
        recall_bundle
    } else {
        None
    };

    let llm_generation = state.namespace_generation();
    let generation = NamespaceTurnGeneration::load(&llm_generation).await;
    generation.ensure_callable()?;

    let initial_directory_instruction = process_directory_instruction(&tool_execution);
    let initial_service_instruction =
        service_activation_instruction(state.environment.service_activation());

    // Assemble the upcoming system prompt and tool definitions before pre-turn
    // compaction so anchor reuse validates the exact upcoming prompt identity
    // (e.g. when consecutive turns activate different skills or tools).
    let resumed_active_skills = matches!(turn_kind, TurnRunKind::ResumeTurn)
        .then(|| state.machine.active_skills().to_vec())
        .filter(|active_skills| !active_skills.is_empty());
    let live_async_workstreams = state.environment.async_workstreams().list();
    super::propagate_unobserved_async_child_taint(state).await;
    let live_project_context = (!state.runtime_config.ephemeral_context)
        .then_some(state.runtime_config.project_startup_context.as_ref())
        .flatten();
    let refreshed_ledger = super::super::project_startup::render_live_project_and_async_context(
        live_project_context,
        &live_async_workstreams,
    );
    state
        .prompt_cache
        .set_project_ledger_section(refreshed_ledger);
    let prompt_build = build_domain_prompt_with_skills(
        &mut state.prompt_cache,
        user_input_for_skills.as_deref(),
        resumed_active_skills.as_deref(),
    );
    let base_system_prompt = prompt_build.system_prompt;

    let include_runtime_delegated_tool = state.prompt_cache.supports_delegated_skill_invocation();
    let include_subagent_tool =
        include_runtime_delegated_tool && state.runtime_config.ad_hoc_subagent_spawn_enabled;
    let include_service_activation = state.environment.service_activation().is_some();
    let include_package_control = state.environment.package_control().is_some();
    let tools = turn_tool_definitions(
        include_runtime_delegated_tool,
        include_subagent_tool,
        include_service_activation,
        include_package_control,
        &tool_execution,
        &state.environment.task_budget_binding,
    )
    .await?;
    let tool_names = tools
        .iter()
        .map(|tool| tool.name.clone())
        .collect::<Vec<_>>();
    let initial_provider_capabilities = generation.capabilities();
    let captured = state
        .environment
        .active_binding
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let effective_provider = captured
        .as_ref()
        .map(|(_, callable)| callable.identity.provider.as_str())
        .unwrap_or_else(|| state.core_config.llm_provider.as_str());
    let model = captured
        .as_ref()
        .map(|(_, callable)| callable.identity.model.clone())
        .unwrap_or_else(|| state.core_config.effective_model().to_string());
    let system_prompt = crate::prompts::format_system_prompt_for_model(
        &base_system_prompt,
        effective_provider,
        &model,
    );
    let active_response_schema = state
        .machine
        .active_turn_response_schema()
        .cloned()
        .or_else(|| state.runtime_config.response_schema.clone());

    let session_key = state
        .machine
        .rollout_path()
        .and_then(|path| path.file_stem())
        .and_then(|stem| stem.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| state.process_path());
    let definition_tokens = crate::runtime::compaction::prompt_definition_tokens(
        &system_prompt,
        &tools,
        active_response_schema.as_ref(),
    );
    let review_overhead = |machine: &crate::agent_machine::AgentMachine| {
        machine.tape_summary().map_or(0, |_| {
            mid_turn_compaction::estimate_runtime_system_instruction_tokens(CHECKPOINT_REVIEW)
        })
    };
    if !should_skip_auto_compaction_for_responses_continuation(state) {
        let additional_prompt_tokens = definition_tokens
            + review_overhead(&state.machine)
            + estimate_pending_turn_prompt_tokens(
                user_input_for_skills.as_deref(),
                turn_recall_bundle.as_deref(),
                initial_directory_instruction.as_deref(),
                initial_service_instruction.as_deref(),
            );
        let calibrated_prompt_tokens = state.machine.calibrated_prompt_tokens(
            Some(effective_provider),
            Some(&model),
            Some(&system_prompt),
            Some(&tools),
            Some(active_response_schema.as_ref()),
            additional_prompt_tokens,
        );
        // A summary cannot reduce the incoming task or its fixed definitions.
        // Avoid rewriting prior turns for an impossible request. Honor a fitting
        // provider measurement even when local definition estimates run high.
        if calibrated_prompt_tokens >= context_window_tokens as usize {
            bounded_output_tokens(
                context_window_tokens,
                additional_prompt_tokens,
                state.runtime_config.max_tokens,
                emit,
            )
            .await?;
        }
        let mut compaction_request = CompactionRequest::automatic_pre_turn()
            .with_additional_prompt_tokens(additional_prompt_tokens)
            .with_calibrated_prompt_tokens(crate::runtime::compaction::pre_turn_pressure_tokens(
                calibrated_prompt_tokens,
                context_window_tokens,
                state.runtime_config.compaction_hard_trigger_ratio,
                &model,
                user_input_for_skills.as_deref(),
            ));
        if state.runtime_config.compaction_preserve_kv_cache_prefix
            && active_response_schema.is_none()
        {
            compaction_request = compaction_request.with_prefix_reuse(
                session_key.clone(),
                system_prompt.clone(),
                tools.clone(),
            );
        }
        let compaction = Box::pin(maybe_compact_context_with_turn_timeout(
            state,
            emit,
            &compaction_request,
            cancel,
        ))
        .await;
        match compaction.result {
            Ok(_) => {}
            Err(e) if compaction.timed_out => {
                debug!(error = %e, "Context compaction stopped after timeout cancellation");
            }
            Err(e) => {
                warn!(error = %e, "Context compaction failed");
            }
        }
        if compaction.timed_out {
            warn!("Context compaction reached the request deadline");
        }
    }
    if check_turn_cancelled(
        &mut state.machine,
        &agent_files,
        &host_mount_requests,
        emit,
        cancel,
    )
    .await?
    {
        return Ok(TurnExecutionOutcome::Finished);
    }

    if matches!(turn_kind, TurnRunKind::NewTurn) {
        state.machine.begin_turn(state.machine.messages().len());
    } else if user_input.is_some() {
        state.machine.note_resumed_user_input();
    }
    if let Some(user_input) = user_input {
        state.machine.add_user_message_parts(user_input);
    }

    state.publish_ensured_skills().await?;
    debug!(
        elapsed_ms = prompt_build.elapsed_ms,
        skills_cache_hit = prompt_build.skills_cache_hit,
        persona_cache_hit = prompt_build.persona_cache_hit,
        active_skills = prompt_build.active_skills.len(),
        cache_builds = prompt_build.metrics.builds,
        cache_hits = prompt_build.metrics.hits,
        "Prepared prompt assembly inputs"
    );
    state
        .machine
        .set_active_skills(prompt_build.active_skills.clone());
    let active_skill_ids = prompt_build
        .active_skills
        .iter()
        .map(|skill| skill.metadata.id.clone())
        .collect::<Vec<_>>();
    let _domain_prompt = prompt_build.domain_prompt;
    let turn_request_controls = if let Some((binding, callable)) = &captured {
        let turn_intent = state.machine.active_turn_request_control_intent();
        if turn_intent.reasoning_effort.is_some() {
            crate::resolve_turn_request_controls(
                &callable.config,
                initial_provider_capabilities,
                state.runtime_config.request_control_intent,
                turn_intent,
            )?
        } else {
            binding.request_controls.clone()
        }
    } else {
        crate::resolve_turn_request_controls(
            &state.core_config,
            initial_provider_capabilities,
            state.runtime_config.request_control_intent,
            state.machine.active_turn_request_control_intent(),
        )?
    };
    let memory_enabled = state.core_config.memory.enabled;
    let context_items = state.machine.context_items().to_vec();
    let context_delta = state.machine.last_context_delta().clone();
    state.machine.record_turn_context_if_changed(
        &model,
        turn_request_controls.reasoning_effort(),
        &system_prompt,
        &context_items,
        &tool_names,
        memory_enabled,
        &active_skill_ids,
        &context_delta,
    );

    let max_tool_loops = if state.runtime_config.max_tool_loops == 0 {
        None
    } else {
        Some(state.runtime_config.max_tool_loops)
    };
    let mut tool_loop_guard =
        ToolLoopGuard::new(max_tool_loops, state.runtime_config.tool_repeat_limit);
    let mut schema_retried = false;
    let mut follow_up = false;
    let mut pending_schema_instruction: Option<String> = None;
    loop {
        if check_turn_cancelled(
            &mut state.machine,
            &agent_files,
            &host_mount_requests,
            emit,
            cancel,
        )
        .await?
        {
            return Ok(TurnExecutionOutcome::Finished);
        }
        let provider = generation.provider();
        if state
            .machine
            .responses_continuation()
            .is_some_and(|continuation| continuation.provider == provider)
        {
            state
                .machine
                .clear_responses_continuation("provider_capability_unavailable");
        }

        let directory_instruction = process_directory_instruction(&tool_execution);
        let service_instruction =
            service_activation_instruction(state.environment.service_activation());
        let request_overhead_tokens = definition_tokens
            + estimate_request_prompt_overhead_tokens(
                turn_recall_bundle.as_deref(),
                pending_schema_instruction.as_deref(),
                directory_instruction.as_deref(),
                service_instruction.as_deref(),
            );
        if follow_up {
            let overhead = request_overhead_tokens + review_overhead(&state.machine);
            Box::pin(maybe_compact_mid_turn_if_needed(
                state,
                emit,
                cancel,
                overhead,
                &system_prompt,
                &tools,
            ))
            .await?;
            if check_turn_cancelled(
                &mut state.machine,
                &agent_files,
                &host_mount_requests,
                emit,
                cancel,
            )
            .await?
            {
                return Ok(TurnExecutionOutcome::Finished);
            }
        }
        follow_up = true;
        // Mid-turn compaction may have created the first checkpoint.
        let request_overhead_tokens = request_overhead_tokens + review_overhead(&state.machine);
        let tape_len_before_request = state.machine.tape_len();
        let prompt_view = state.machine.prompt_view();
        let estimated_prompt_tokens = state.machine.calibrated_prompt_tokens(
            Some(effective_provider),
            Some(&model),
            Some(&system_prompt),
            Some(&tools),
            Some(active_response_schema.as_ref()),
            request_overhead_tokens,
        );
        let context_revision = prompt_view.reference_context.revision;
        let messages = prompt_view.messages;
        let mut llm_messages = crate::llm::project_messages(&messages, true);
        let mut trailing_context_parts = Vec::new();
        if let Some(instruction) = directory_instruction.as_deref() {
            trailing_context_parts.push(instruction);
        }
        if let Some(instruction) = service_instruction.as_deref() {
            trailing_context_parts.push(instruction);
        }
        if let Some(recall_bundle) = turn_recall_bundle.as_deref() {
            trailing_context_parts.push(recall_bundle);
        }
        if state.machine.tape_summary().is_some() {
            trailing_context_parts.push(CHECKPOINT_REVIEW);
        }
        if let Some(instruction) = pending_schema_instruction.as_deref() {
            trailing_context_parts.push(instruction);
        }
        if !trailing_context_parts.is_empty() {
            llm_messages.push(crate::llm::Message::context(
                trailing_context_parts.join("\n\n"),
            ));
        }
        // Check the actual next turn again after compaction, including retained
        // history, summary, evidence, current definitions and trailing instructions.
        let output_limit = bounded_output_tokens(
            context_window_tokens,
            estimated_prompt_tokens,
            state.runtime_config.max_tokens,
            emit,
        )
        .await?;
        let mut request = build_generation_request(
            Some(system_prompt.clone()),
            llm_messages,
            tools.clone(),
            Some(state.runtime_config.temperature),
            Some(output_limit as i32),
        );
        request.response_schema = active_response_schema.clone();
        let request_controls = turn_request_controls.clone();
        let wire_reasoning = if effective_provider == "pool"
            && matches!(
                request_controls.source,
                crate::RequestControlSource::ModelDefault
                    | crate::RequestControlSource::ProviderDefault
            ) {
            alan_agent_protocol::ReasoningControls::default()
        } else {
            request_controls.reasoning
        };
        request = request
            .with_reasoning_controls(wire_reasoning)
            .with_session_key(session_key.clone());

        let reasoning_effort_log = request_controls
            .reasoning_effort()
            .map(|effort| effort.to_string());
        info!(
            messages = messages.len(),
            estimated_prompt_tokens,
            context_revision,
            tools = tools.len(),
            provider,
            reasoning_effort = reasoning_effort_log.as_deref(),
            request_control_source = ?request_controls.source,
            "LLM request"
        );

        let streaming_requested = match state.runtime_config.streaming_mode {
            crate::config::StreamingMode::Off => false,
            crate::config::StreamingMode::On | crate::config::StreamingMode::Auto => true,
        };
        if streaming_requested {
            debug!("Streaming mode requested; generation uses request/response file semantics");
        }
        let llm_request_timeout_secs = state.runtime_config.llm_request_timeout_secs;
        let live = LiveTurnStream::new(
            agent_files.clone(),
            active_response_schema.is_none(),
            u64::from(context_window_tokens),
        );
        let active_config = captured
            .as_ref()
            .map(|(_, callable)| &callable.config)
            .unwrap_or(&state.core_config);
        let supported_reasoning_efforts: Option<Vec<alan_agent_protocol::ReasoningEffort>> =
            if effective_provider == "pool" {
                None
            } else if let Some(info) = active_config.effective_model_info() {
                Some(info.supported_reasoning_efforts.clone())
            } else if active_config.llm_provider
                == crate::config::LlmProvider::GoogleGeminiGenerateContent
            {
                Some(
                    alan_llm::gemini_catalog::infer_gemini_provider_model(
                        &active_config.google_gemini_generate_content_model,
                    )
                    .supported_reasoning_efforts,
                )
            } else {
                None
            };
        let turn_generation = generation
            .clone()
            .with_supported_reasoning_efforts(supported_reasoning_efforts);
        let request_start = Instant::now();
        let response = match Box::pin(turn_generation.generate(
            &llm_generation,
            request,
            llm_request_timeout_secs,
            cancel,
            &live,
            emit,
        ))
        .await
        {
            Ok(response) => response,
            Err(error) => {
                accepted_output::abandon(&live, emit).await;
                if let Some(exhausted) =
                    error.downcast_ref::<crate::agent_machine::task_budget::Exhausted>()
                {
                    if crate::runtime::task_budget::try_auto_extend(state, exhausted, cancel, emit)
                        .await?
                    {
                        continue;
                    }
                    return Err(error);
                }
                if error.is::<super::NamespaceOperationUncertainty>() {
                    return Err(error);
                }
                if cancel.is_cancelled()
                    && check_turn_cancelled(
                        &mut state.machine,
                        &agent_files,
                        &host_mount_requests,
                        emit,
                        cancel,
                    )
                    .await?
                {
                    return Ok(TurnExecutionOutcome::Finished);
                }
                log_generation_failure(request_start, &error);
                if let Some((duration, reason)) = crate::retry::rate_limit_backoff(&error) {
                    state
                        .environment
                        .async_workstreams()
                        .record_rate_limit_backoff(duration, reason);
                }
                let message = generation_error_message(&error);
                emit(Event::Error {
                    message: message.clone(),
                    recoverable: true,
                })
                .await;
                return Err(anyhow::anyhow!(message));
            }
        };
        live.check()?;

        if let Some(usage) = response.usage {
            if let Ok(prompt_tokens) = usize::try_from(usage.prompt_tokens) {
                state.machine.record_prompt_budget_anchor(
                    effective_provider,
                    &model,
                    &system_prompt,
                    &tools,
                    active_response_schema.as_ref(),
                    tape_len_before_request,
                    prompt_tokens,
                    request_overhead_tokens,
                );
            }
            info!(
                prompt_tokens = usage.prompt_tokens,
                completion_tokens = usage.completion_tokens,
                total_tokens = usage.total_tokens,
                reasoning_tokens = ?usage.reasoning_tokens,
                "LLM usage"
            );
        }
        crate::runtime::task_budget::publish_state(state).await;

        for warning in &response.warnings {
            crate::runtime::ui_surfaces::warning(&state.agent_files(), warning.clone())
                .await
                .context("write provider warning UI state")?;
            emit(Event::Warning {
                message: warning.clone(),
            })
            .await;
        }

        let tool_calls = normalize_tool_calls(response.tool_calls);

        pending_schema_instruction = None;
        if response_schema::enforce_or_recover(
            active_response_schema.as_ref(),
            !tool_calls.is_empty(),
            &response.content,
            &live,
            &mut pending_schema_instruction,
            &mut schema_retried,
            emit,
        )
        .await?
        {
            continue;
        }

        let streamed_live = accepted_output::publish_accepted(
            &live,
            &agent_files,
            &response.content,
            response.thinking.as_deref(),
            emit,
        )
        .await?;

        let assistant_message_persisted = if !tool_calls.is_empty() {
            let machine_tool_calls: Vec<crate::tape::ToolRequest> = tool_calls
                .iter()
                .map(|tc| crate::tape::ToolRequest {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                    arguments: if tc.name == "request_mount" {
                        crate::runtime::mount_request_tool::durable_mount_request_arguments(
                            &tc.arguments,
                        )
                    } else {
                        tc.arguments.clone()
                    },
                })
                .collect();
            state
                .machine
                .add_assistant_message_with_tool_calls_and_reasoning(
                    &response.content,
                    machine_tool_calls,
                    response.thinking.as_deref(),
                    response.thinking_signature.as_deref(),
                    &response.redacted_thinking,
                );
            true
        } else if !response.content.is_empty() {
            state.machine.add_assistant_message_with_reasoning(
                &response.content,
                response.thinking.as_deref(),
                response.thinking_signature.as_deref(),
                &response.redacted_thinking,
            );
            true
        } else {
            false
        };

        if assistant_message_persisted && !response.content.is_empty() {
            if !streamed_live {
                agent_files
                    .write_assistant_output(&response.content)
                    .await
                    .context("write namespace assistant output")?;
            }
            writer
                .append_assistant_response(
                    &response.content,
                    state.machine.current_submission_id(),
                    state.machine.related_submission_ids(),
                    tool_calls.is_empty(),
                )
                .await
                .context("write namespace turn tape state")?;
            if tool_calls.is_empty() && state.machine.tracks_project_reply(true) {
                // Bind the actual final Tape text to its submission without copying it.
                state.machine.record_event("final_response", serde_json::json!({
                    "input":state.machine.current_submission_id(),
                    "sha256":crate::agent_machine::owner_work::digest(response.content.as_bytes())
                }));
            }
        }

        if !tool_calls.is_empty() {
            match Box::pin(orchestrate_tool_batch(
                &mut tool_loop_guard,
                state,
                &tool_calls,
                ToolOrchestratorInputs {
                    explicit_command: false,
                    cancel,
                    steering_broker,
                },
                writer,
                emit,
            ))
            .await?
            {
                ToolBatchOrchestratorOutcome::ContinueTurnLoop { .. } => {}
                ToolBatchOrchestratorOutcome::PauseTurn => return Ok(TurnExecutionOutcome::Paused),
                ToolBatchOrchestratorOutcome::EndTurn { surfaces_refreshed } => {
                    if !cancel.is_cancelled() {
                        let memory_runtime = turn_memory_runtime(state);
                        finalize_turn_memory_best_effort(
                            memory_runtime,
                            FinalizeTurnMemoryRequest {
                                surfaces_refreshed,
                                surfaces_context: "turn-ended-after-tool-batch",
                                promotion_context: "after tool-driven end turn",
                            },
                        )
                        .await;
                    }
                    if !state.machine.submission_was_cancelled() {
                        check_turn_cancelled(
                            &mut state.machine,
                            &agent_files,
                            &host_mount_requests,
                            emit,
                            cancel,
                        )
                        .await?;
                    }
                    return Ok(TurnExecutionOutcome::Finished);
                }
            }
            continue;
        }

        let memory_runtime = turn_memory_runtime(state);
        finalize_turn_memory_best_effort(
            memory_runtime,
            FinalizeTurnMemoryRequest {
                surfaces_refreshed: false,
                surfaces_context: "turn-completed",
                promotion_context: "after completed turn",
            },
        )
        .await;
        if check_turn_cancelled(
            &mut state.machine,
            &agent_files,
            &host_mount_requests,
            emit,
            cancel,
        )
        .await?
        {
            return Ok(TurnExecutionOutcome::Finished);
        }
        if let Err(error) = state.machine.record_closed_tape() {
            tracing::warn!(%error, "Tape point unavailable");
        }
        emit_task_completed_success(emit, "Task completed").await?;
        return Ok(TurnExecutionOutcome::Finished);
    }
}

#[cfg(test)]
mod tests;

pub(in crate::runtime) async fn orchestrate_tool_batch<E, F>(
    loop_guard: &mut ToolLoopGuard,
    state: &mut RuntimeLoopState,
    tool_calls: &[NormalizedToolCall],
    inputs: ToolOrchestratorInputs<'_>,
    writer: &NamespaceTapeWriter,
    emit: &mut E,
) -> Result<ToolBatchOrchestratorOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    orchestrate_tool_batch_internal(
        loop_guard,
        state,
        tool_calls,
        inputs,
        (None, None),
        writer,
        emit,
    )
    .await
}
pub(super) async fn finalize_replayed_tool_end_turn_best_effort(
    state: &mut RuntimeLoopState,
    cancel: &CancellationToken,
    surfaces_refreshed: bool,
    surfaces_context: &'static str,
    promotion_context: &'static str,
) {
    if !cancel.is_cancelled() {
        let memory_runtime = turn_memory_runtime(state);
        finalize_turn_memory_best_effort(
            memory_runtime,
            FinalizeTurnMemoryRequest {
                surfaces_refreshed,
                surfaces_context,
                promotion_context,
            },
        )
        .await;
    }

    if cancel.is_cancelled() {
        state.machine.mark_submission_cancelled();
    }
    state.machine.set_turn_activity(TurnActivityState::Idle);
}
