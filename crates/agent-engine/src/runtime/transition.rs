//! Accepted-submission transition for one Agent Machine.
//! The outer Process loop owns input transport and lifecycle control. Once it accepts a
//! submission, this module advances Machine state and returns only the control outcome the outer
//! loop needs.

pub(crate) mod accepted_submission;
pub(crate) mod codemode_proposals;
pub(crate) mod directory_control;
mod explicit_command;
mod mcp_file;
mod submission;
pub(crate) use submission::{
    handle_submission_with_cancel, handle_submission_with_cancel_and_steering,
};
mod namespace_environment;
pub(crate) use namespace_environment::read_action_evidence;
mod new_agent;
pub(crate) mod owner_work;
mod promote_agent;
#[cfg(test)]
mod read_batch_tests;
mod turn_execution;
mod virtual_dispatch;
use turn_execution::finalize_replayed_tool_end_turn_best_effort;
pub use turn_execution::validate_response_schema;

pub(crate) use accepted_submission::{accepts_inband_submissions, advance_accepted_submission};
use turn_execution::run_turn_with_writer;
#[cfg(test)]
pub(in crate::runtime) use turn_execution::{orchestrate_tool_batch, run_turn_with_cancel};

#[cfg(test)]
pub(super) use namespace_environment::NamespaceRequestRecord;
pub(crate) use namespace_environment::{
    ChildEventWake, ChildEventWatchers, CtlCorrelation, DecisionProvenance,
    HostMountTerminalResult, HostMountTerminalStatus, NamespaceAgentFiles, NamespaceChildLaunch,
    NamespaceDecisionConnection, NamespaceGeneration, NamespaceHostMountRequests,
    NamespaceOperationCleanup, NamespaceOperationUncertainty, NamespaceProcessFiles,
    NamespaceTapeWriter, NamespaceToolActionEvidence, NamespaceToolAuthorization,
    NamespaceToolExecution, NamespaceToolProcessError, PendingActionPublication,
    RuntimeControlEvent,
};
pub use namespace_environment::{
    NamespaceActionRecord, NamespaceDecision, NamespaceDecisionFailure,
    NamespaceDecisionUncertainty, NamespaceEvaluation, NamespaceEvaluationFailure,
    NamespaceEvaluationUncertainty, NamespaceRuntimeEnvironment, NamespaceToolActionOutput,
    NamespaceTurnOutput, NamespaceTurnRuntime, NamespaceTurnRuntimeConfig,
};

use std::collections::VecDeque;

use alan_agent_protocol::{Event, Op, Submission};
use anyhow::{Context, Result};
use tokio_util::sync::CancellationToken;

use crate::{
    agent_machine::{AgentMachine, DeferredRuntimeAction, NormalizedToolCall, TurnActivityState},
    approval::replays_tool_calls,
    config::Config,
    runtime::RuntimeConfig,
};

use super::loop_guard::ToolLoopGuard;
use super::steering_queue::handle_queued_steering_inputs;
use super::submission_handlers::{RuntimeOpAction, handle_non_compaction_runtime_op};
use super::tool_authorization::{
    ToolAuthorizationOutcome, ToolAuthorizationRequest, authorize_tool_call,
};
use super::tool_batch::{
    ToolBatchOrchestratorOutcome, ToolOrchestratorInputs, ToolOrchestratorOutcome,
    approved_replay_call_index,
};
use super::tool_execution::{
    ToolExecutionOutcome, ToolExecutionRequest, execute_allowed_tool_call,
};
use super::tool_resolution::{ToolResolutionOutcome, ToolResolutionRequest, resolve_tool_call};
use super::turn_input::TurnInputBroker;
#[allow(
    unused_imports,
    reason = "these helpers are imported here for the adjacent white-box test module"
)]
use super::turn_support::{
    cancel_current_task, emit_streaming_chunks, normalize_tool_calls, split_text_for_typing,
};
#[allow(
    unused_imports,
    reason = "Re-exported into transition submodules via super::VirtualToolOutcome"
)]
use super::virtual_tool::VirtualToolOutcome;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DeferredRuntimeActionExit {
    Completed,
    Cancelled,
}

/// Process-loop aggregate for one Agent Machine and its stable transition dependencies.
///
/// Transition-local execution state belongs exclusively to `machine`; the remaining fields are
/// configuration, namespace capability sources, and derived prompt inputs.
pub(super) struct RuntimeLoopState {
    pub(super) machine: AgentMachine,
    pub(super) environment: NamespaceRuntimeEnvironment,
    pub(super) core_config: Config,
    pub(super) runtime_config: RuntimeConfig,
    pub(super) prompt_cache: super::prompt_cache::PromptAssemblyCache,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransitionCompletion {
    Completed,
    Paused,
}

pub(crate) struct AcceptedSubmissionOutcome {
    pub(crate) result: Result<TransitionCompletion>,
    pub(crate) requeue_inband_submissions: bool,
    pub(crate) deferred_actions: VecDeque<DeferredRuntimeAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnRunKind {
    NewTurn,
    ResumeTurn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnExecutionOutcome {
    Finished,
    Paused,
}

impl RuntimeLoopState {
    fn active_provider_and_model(&self) -> (String, String) {
        let captured = self
            .environment
            .active_binding
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((_, callable)) = captured.as_ref() {
            (
                callable.identity.provider.clone(),
                callable.identity.model.clone(),
            )
        } else {
            (
                self.core_config.llm_provider.as_str().to_string(),
                self.core_config.effective_model().to_string(),
            )
        }
    }

    pub(crate) fn context_window_tokens(&self) -> u32 {
        self.environment
            .active_binding
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map_or(
                self.runtime_config.context_window_tokens,
                |(_, callable)| callable.config.effective_context_window_tokens(),
            )
    }

    /// Authoritative AgentFS path for the Process that owns this runtime state.
    pub(crate) fn process_path(&self) -> String {
        self.process_files()
            .process_path()
            .unwrap_or_else(|_| self.agent_path().replacen("/agent/", "/proc/", 1))
    }

    /// AgentFS projection path for the owning Process.
    pub(crate) fn agent_path(&self) -> &str {
        self.environment.agent_path()
    }

    pub(crate) fn child_run_registry(&self) -> &super::child_runs::ChildRunRegistry {
        self.environment.child_run_registry()
    }

    pub(crate) fn namespace_generation(&self) -> NamespaceGeneration {
        self.environment
            .generation()
            .with_task_budget(self.machine.task_budget.clone())
    }

    pub(crate) fn agent_files(&self) -> NamespaceAgentFiles {
        self.environment.agent_files()
    }

    pub(crate) fn process_files(&self) -> NamespaceProcessFiles {
        self.environment.process_files()
    }

    pub(crate) fn child_launch(&self) -> NamespaceChildLaunch {
        self.environment.child_launch()
    }

    pub(crate) fn tool_execution(&self) -> NamespaceToolExecution {
        self.environment.tool_execution()
    }

    pub(crate) fn tool_authorization(&self) -> NamespaceToolAuthorization {
        self.environment.tool_authorization()
    }
}

pub(super) fn compaction_runtime(
    state: &mut RuntimeLoopState,
) -> super::compaction::CompactionRuntime<'_> {
    let generation = state.namespace_generation();
    let agent_files = state.agent_files();
    let process_path = state.process_path();
    let (provider, model) = state.active_provider_and_model();
    let settings = super::compaction::CompactionSettings::new(
        state.runtime_config.compaction_trigger_messages,
        state.runtime_config.compaction_keep_last,
        state.context_window_tokens(),
        state.runtime_config.compaction_soft_trigger_ratio,
        state.runtime_config.compaction_hard_trigger_ratio,
    )
    .with_generation_limits(
        state.runtime_config.max_tokens,
        alan_llm::supports_non_reasoning_checkpoint(&provider, &model),
    );
    let memory = super::compaction::CompactionMemory::new(
        state.core_config.memory.enabled,
        state
            .runtime_config
            .writable_memory_dir(&state.core_config.memory)
            .map(ToOwned::to_owned),
        process_path,
    );
    super::compaction::CompactionRuntime::new(
        &mut state.machine,
        generation,
        agent_files,
        settings,
        memory,
    )
}

pub(super) fn delegated_skill_runtime(
    state: &mut RuntimeLoopState,
) -> super::delegated_skill_tool::DelegatedSkillRuntime<'_> {
    let agent_files = state.agent_files();
    let host_mount_requests = state.environment.host_mount_requests();
    let child_run_registry = state.child_run_registry().clone();
    let async_workstreams = state.environment.async_workstreams().clone();
    let write_isolation_queue = state.environment.write_isolation_queue().clone();
    let workspace_isolation = state.environment.workspace_isolation().cloned();
    let child_launch = state.child_launch();
    let tool_execution = state.tool_execution();
    let parent_process_path = state.process_path();
    let (workstream_store, rollouts_dir) = state.runtime_config.delegated_workstream_refs();
    let memory_store_backing = state.runtime_config.memory_store_backing.clone();
    let goals_dir = state.runtime_config.goals_dir.clone();
    let child_runtime_inputs = super::delegated_skill_tool::DelegatedChildRuntimeInputs::new(
        child_launch,
        tool_execution,
        child_run_registry,
        parent_process_path,
    )
    .with_async_workstreams(async_workstreams)
    .with_write_isolation_queue(write_isolation_queue)
    .with_workspace_isolation(workspace_isolation)
    .with_workstream_store(workstream_store)
    .with_rollouts_dir(rollouts_dir)
    .with_memory_store_backing(memory_store_backing)
    .with_goals_dir(goals_dir);
    super::delegated_skill_tool::DelegatedSkillRuntime::new(
        &mut state.machine,
        &mut state.prompt_cache,
        agent_files,
        host_mount_requests,
        child_runtime_inputs,
    )
}

pub(super) fn child_run_termination_runtime(
    state: &mut RuntimeLoopState,
) -> super::child_run_termination_tool::ChildRunTerminationRuntime<'_> {
    let agent_files = state.agent_files();
    let tool_execution = state.tool_execution();
    let child_run_registry = state.child_run_registry().clone();
    let parent_process_path = state.process_path();
    super::child_run_termination_tool::ChildRunTerminationRuntime::new(
        &mut state.machine,
        &state.runtime_config.policy_engine,
        &state.runtime_config.governance,
        agent_files,
        tool_execution,
        child_run_registry,
        parent_process_path,
    )
}

pub(super) fn mount_request_runtime(
    state: &mut RuntimeLoopState,
) -> super::mount_request_tool::MountRequestRuntime<'_> {
    let agent_files = state.agent_files();
    let host_mount_requests = state.environment.host_mount_requests();
    let tool_execution = state.tool_execution();
    super::mount_request_tool::MountRequestRuntime::new(
        &mut state.machine,
        &state.runtime_config.policy_engine,
        &state.runtime_config.governance,
        agent_files,
        host_mount_requests,
        tool_execution,
    )
}

pub(super) fn agent_interaction_runtime(
    state: &mut RuntimeLoopState,
) -> super::interaction_tools::AgentInteractionRuntime<'_> {
    let agent_files = state.agent_files();
    super::interaction_tools::AgentInteractionRuntime::new(&mut state.machine, agent_files)
}

pub(super) fn service_activation_runtime(
    state: &mut RuntimeLoopState,
) -> Option<super::service_activation_tool::ServiceActivationRuntime<'_>> {
    let authority = state.environment.service_activation().cloned()?;
    let agent_files = state.agent_files();
    Some(
        super::service_activation_tool::ServiceActivationRuntime::new(
            &mut state.machine,
            agent_files,
            authority,
        ),
    )
}

pub(super) async fn dispatch_virtual_tool_call<E, F>(
    state: &mut RuntimeLoopState,
    tool_call: &NormalizedToolCall,
    tool_arguments: &serde_json::Value,
    cancel: &CancellationToken,
    task_cancel: &CancellationToken,
    allow_approved_tool_escalation_execution: bool,
    emit: &mut E,
) -> Result<VirtualToolOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    virtual_dispatch::dispatch_virtual_tool_call(
        state,
        tool_call,
        tool_arguments,
        cancel,
        task_cancel,
        allow_approved_tool_escalation_execution,
        emit,
    )
    .await
}

mod tool_inputs;
use tool_inputs::{finish_loop_guard_end_turn, submission_runtime};
pub(super) use tool_inputs::{
    tool_authorization_runtime, tool_execution_runtime, tool_resolution_runtime,
};

pub(super) fn turn_memory_runtime(
    state: &mut RuntimeLoopState,
) -> super::turn_memory::TurnMemoryRuntime<'_> {
    let memory_dir = state
        .runtime_config
        .writable_memory_dir(&state.core_config.memory)
        .map(ToOwned::to_owned);
    let process_path = state.process_path();
    let project_cwd = state
        .tool_execution()
        .default_cwd()
        .map(|cwd| cwd.to_string_lossy().into_owned());
    let llm_request_timeout_secs = state.runtime_config.llm_request_timeout_secs;
    let dream_llm_eval_judge = state.core_config.memory.dream_llm_eval_judge;
    super::turn_memory::TurnMemoryRuntime::new(
        &mut state.machine,
        memory_dir,
        process_path,
        llm_request_timeout_secs,
    )
    .with_project_cwd(project_cwd)
    .with_dream_llm_eval_judge(dream_llm_eval_judge)
}

#[cfg(test)]
pub(super) async fn replay_approved_tool_call_with_cancel<E, F>(
    state: &mut RuntimeLoopState,
    tool_call: &NormalizedToolCall,
    approved_unknown_effect_call_id: Option<&str>,
    approved_tool_escalation_call_id: Option<&str>,
    inputs: ToolOrchestratorInputs<'_>,
    emit: &mut E,
) -> Result<ToolBatchOrchestratorOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    replay_approved_tool_batch_with_cancel(
        state,
        std::slice::from_ref(tool_call),
        approved_unknown_effect_call_id,
        approved_tool_escalation_call_id,
        inputs,
        emit,
    )
    .await
}

#[cfg(test)]
pub(super) async fn replay_approved_tool_batch_with_cancel<E, F>(
    state: &mut RuntimeLoopState,
    tool_calls: &[NormalizedToolCall],
    approved_unknown_effect_call_id: Option<&str>,
    approved_tool_escalation_call_id: Option<&str>,
    inputs: ToolOrchestratorInputs<'_>,
    emit: &mut E,
) -> Result<ToolBatchOrchestratorOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    let writer = state.agent_files().begin_tape_generation().await?;
    let result = replay_approved_tool_batch_with_writer(
        state,
        tool_calls,
        approved_unknown_effect_call_id,
        approved_tool_escalation_call_id,
        inputs,
        &writer,
        emit,
    )
    .await;
    let closed = writer.finish().await;
    result.and_then(|outcome| closed.map(|()| outcome))
}

async fn replay_approved_tool_batch_with_writer<E, F>(
    state: &mut RuntimeLoopState,
    tool_calls: &[NormalizedToolCall],
    approved_unknown_effect_call_id: Option<&str>,
    approved_tool_escalation_call_id: Option<&str>,
    inputs: ToolOrchestratorInputs<'_>,
    writer: &NamespaceTapeWriter,
    emit: &mut E,
) -> Result<ToolBatchOrchestratorOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    let max_tool_loops =
        (state.runtime_config.max_tool_loops != 0).then_some(state.runtime_config.max_tool_loops);
    let approved_unknown_effect_call_index =
        approved_replay_call_index(tool_calls, approved_unknown_effect_call_id);
    let approved_tool_escalation_call_index =
        approved_replay_call_index(tool_calls, approved_tool_escalation_call_id);
    let mut loop_guard = ToolLoopGuard::new(max_tool_loops, state.runtime_config.tool_repeat_limit);
    orchestrate_tool_batch_internal(
        &mut loop_guard,
        state,
        tool_calls,
        inputs,
        (
            approved_unknown_effect_call_index,
            approved_tool_escalation_call_index,
        ),
        writer,
        emit,
    )
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "tool call orchestrator keeps approval replay flags and codemode proposal collection explicit"
)]
async fn orchestrate_tool_call<E, F>(
    loop_guard: &mut ToolLoopGuard,
    state: &mut RuntimeLoopState,
    tool_call: &NormalizedToolCall,
    inputs: ToolOrchestratorInputs<'_>,
    allow_approved_unknown_effect_execution: bool,
    allow_approved_tool_escalation_execution: bool,
    codemode_proposals_out: Option<&mut Vec<serde_json::Value>>,
    emit: &mut E,
) -> Result<ToolOrchestratorOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    if inputs.cancel.is_cancelled() {
        super::turn_support::check_turn_cancelled(
            &mut state.machine,
            &state.environment.agent_files(),
            &state.environment.host_mount_requests(),
            emit,
            inputs.cancel,
        )
        .await?;
        return Ok(ToolOrchestratorOutcome::EndTurn);
    }
    let budget = state.machine.task_budget.clone();
    if let Some(budget) = budget {
        budget
            .reserve(crate::agent_machine::task_budget::Admission::Tool)
            .await?;
        let operation_state = &mut *state;
        let operation_emit = &mut *emit;
        let result = budget
            .run(inputs.cancel, |stop| async move {
                Box::pin(orchestrate_tool_call_inner(
                    loop_guard,
                    operation_state,
                    tool_call,
                    ToolOrchestratorInputs {
                        cancel: &stop,
                        ..inputs
                    },
                    (
                        allow_approved_unknown_effect_execution,
                        allow_approved_tool_escalation_execution,
                    ),
                    inputs.cancel,
                    codemode_proposals_out,
                    operation_emit,
                ))
                .await
            })
            .await;
        if inputs.cancel.is_cancelled()
            && result
                .as_ref()
                .is_err_and(|error| error.is::<crate::agent_machine::task_budget::Exhausted>())
        {
            if !state.machine.submission_was_cancelled() {
                super::turn_support::check_turn_cancelled(
                    &mut state.machine,
                    &state.environment.agent_files(),
                    &state.environment.host_mount_requests(),
                    emit,
                    inputs.cancel,
                )
                .await?;
            }
            return Ok(ToolOrchestratorOutcome::EndTurn);
        }
        result
    } else {
        Box::pin(orchestrate_tool_call_inner(
            loop_guard,
            state,
            tool_call,
            inputs,
            (
                allow_approved_unknown_effect_execution,
                allow_approved_tool_escalation_execution,
            ),
            inputs.cancel,
            codemode_proposals_out,
            emit,
        ))
        .await
    }
}

pub(super) async fn propagate_unobserved_async_child_taint(state: &mut RuntimeLoopState) {
    for ws in state.environment.async_workstreams().list() {
        if ws.context_tainted
            && state
                .machine
                .mark_tainted_async_run_observed(&ws.child_run_id)
        {
            let label = ws.stream_name.as_deref().unwrap_or(ws.role.as_str());
            let provenance = crate::agent_machine::TaintProvenance::tainted_subagent(
                label,
                &ws.taint_provenance,
            );
            state.machine.mark_context_tainted_durable(provenance).await;
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "inner tool call orchestrator keeps task cancellation, approval flags, and proposal sink explicit"
)]
async fn orchestrate_tool_call_inner<E, F>(
    loop_guard: &mut ToolLoopGuard,
    state: &mut RuntimeLoopState,
    tool_call: &NormalizedToolCall,
    inputs: ToolOrchestratorInputs<'_>,
    approved_execution: (bool, bool),
    task_cancel: &CancellationToken,
    codemode_proposals_out: Option<&mut Vec<serde_json::Value>>,
    emit: &mut E,
) -> Result<ToolOrchestratorOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    let (allow_approved_unknown_effect_execution, allow_approved_tool_escalation_execution) =
        approved_execution;
    let tool_arguments = tool_call.arguments.clone();

    let bridge = mcp_file::is_call(tool_call);
    if !bridge
        && inputs.explicit_command
        && let Some(outcome) =
            explicit_command::try_standalone_cd(state, tool_call, emit, inputs.cancel, task_cancel)
                .await?
    {
        return Ok(outcome);
    }

    if let Some(msg) = loop_guard.before_tool_call(&tool_call.name, &tool_arguments) {
        super::ui_surfaces::error_notice(&state.agent_files(), &msg).await?;
        emit(Event::Error {
            message: msg.clone(),
            recoverable: true,
        })
        .await;
        emit(Event::TextDelta {
            chunk: msg,
            is_final: true,
        })
        .await;
        return Ok(ToolOrchestratorOutcome::EndTurn);
    }

    propagate_unobserved_async_child_taint(state).await;

    match Box::pin(dispatch_virtual_tool_call(
        state,
        tool_call,
        &tool_arguments,
        inputs.cancel,
        task_cancel,
        allow_approved_tool_escalation_execution,
        emit,
    ))
    .await?
    {
        VirtualToolOutcome::NotVirtual => {}
        VirtualToolOutcome::Continue { refresh_context } => {
            return Ok(ToolOrchestratorOutcome::ContinueToolBatch { refresh_context });
        }
        VirtualToolOutcome::PauseTurn => return Ok(ToolOrchestratorOutcome::PauseTurn),
        VirtualToolOutcome::EndTurn => return Ok(ToolOrchestratorOutcome::EndTurn),
    }

    struct Requeue<'a>(
        &'a crate::runtime::mcp::inbox::McpInbox,
        &'a str,
        Option<crate::runtime::mcp::inbox::Pending>,
    );
    impl Drop for Requeue<'_> {
        fn drop(&mut self) {
            if let Some(p) = self.2.take() {
                let _ = self.0.pause(self.1, p);
            }
        }
    }
    let inbox = state.environment.mcp_inbox.clone();
    let (mcp_pending, resolved_tool, capability, cwd) = if bridge {
        let guard = Requeue(
            &inbox,
            &tool_call.id,
            Some(inbox.take(&tool_call.id, &tool_call.name, &tool_call.arguments)?),
        );
        let p = guard.2.as_ref().context("missing pending MCP effect")?;
        p.effect.validate().await?;
        let capability = p.effect.capability();
        (Some(guard), None, capability, None)
    } else {
        let request = ToolResolutionRequest {
            tool_call,
            tool_arguments: &tool_arguments,
        };
        let ToolResolutionOutcome::Resolved(tool) =
            resolve_tool_call(tool_resolution_runtime(state), request, emit).await?
        else {
            return Ok(ToolOrchestratorOutcome::ContinueToolBatch {
                refresh_context: false,
            });
        };
        let capability = tool.capability;
        let cwd = tool.current_cwd.clone();
        (None, Some(tool), capability, cwd)
    };

    propagate_unobserved_async_child_taint(state).await;

    let authorization_runtime = tool_authorization_runtime(state);
    let authorization_request = ToolAuthorizationRequest {
        explicit_command: !bridge && inputs.explicit_command,
        tool_call,
        tool_arguments: &tool_arguments,
        tool_capability: capability,
        current_tool_cwd: cwd.as_deref(),
        allow_approved_tool_escalation_execution,
        cancel: inputs.cancel,
    };
    let tool_audit = match Box::pin(authorize_tool_call(
        authorization_runtime,
        authorization_request,
        emit,
    ))
    .await?
    {
        ToolAuthorizationOutcome::Authorized { audit } => Some(audit),
        ToolAuthorizationOutcome::Completed => {
            if let Some(mut guard) = mcp_pending {
                guard.2.take();
            }
            return Ok(ToolOrchestratorOutcome::ContinueToolBatch {
                refresh_context: false,
            });
        }
        ToolAuthorizationOutcome::PauseTurn => {
            if let Some(mut guard) = mcp_pending
                && let Some(p) = guard.2.take()
            {
                state.environment.mcp_inbox.pause(&tool_call.id, p)?;
            }
            return Ok(ToolOrchestratorOutcome::PauseTurn);
        }
    };

    if let Some(mut guard) = mcp_pending {
        let p = guard.2.take().context("missing pending MCP effect")?;
        return mcp_file::dispatch(state, tool_call, p, tool_audit, inputs.cancel, emit).await;
    }
    let resolved_tool = resolved_tool.context("missing resolved mounted tool")?;
    let mut execution_runtime = tool_execution_runtime(state);
    if let Some(out) = codemode_proposals_out {
        execution_runtime = execution_runtime.with_codemode_proposals_out(out);
    }
    let execution_request = ToolExecutionRequest {
        task_cancel,
        tool_call,
        tool_arguments: &tool_arguments,
        tool_timeout_secs: resolved_tool.timeout_secs,
        tool_capability: resolved_tool.capability,
        current_tool_cwd: resolved_tool.current_cwd.as_deref(),
        tool_audit,
        approval: if allow_approved_unknown_effect_execution
            || allow_approved_tool_escalation_execution
        {
            "approved"
        } else {
            "not_required"
        },
        allow_approved_unknown_effect_execution,
        cancel: inputs.cancel,
    };
    match Box::pin(execute_allowed_tool_call(
        execution_runtime,
        execution_request,
        emit,
    ))
    .await?
    {
        ToolExecutionOutcome::Completed => Ok(ToolOrchestratorOutcome::ContinueToolBatch {
            refresh_context: false,
        }),
        ToolExecutionOutcome::PauseTurn => Ok(ToolOrchestratorOutcome::PauseTurn),
        ToolExecutionOutcome::EndTurn => Ok(ToolOrchestratorOutcome::EndTurn),
    }
}

async fn orchestrate_tool_batch_internal<E, F>(
    loop_guard: &mut ToolLoopGuard,
    state: &mut RuntimeLoopState,
    tool_calls: &[NormalizedToolCall],
    inputs: ToolOrchestratorInputs<'_>,
    approved_call_indices: (Option<usize>, Option<usize>),
    writer: &NamespaceTapeWriter,
    emit: &mut E,
) -> Result<ToolBatchOrchestratorOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    let (approved_unknown_effect_call_index, approved_tool_escalation_call_index) =
        approved_call_indices;
    let mut refresh_context = false;
    let mut deferred_proposals: Vec<codemode_proposals::PendingCodemodeProposalBatch> = Vec::new();

    let mut idx = 0;
    while idx < tool_calls.len() {
        let tool_call = &tool_calls[idx];
        let allow_approved_unknown_effect_execution =
            approved_unknown_effect_call_index.is_some_and(|approved_index| approved_index == idx);
        let allow_approved_tool_escalation_execution =
            approved_tool_escalation_call_index.is_some_and(|approved_index| approved_index == idx);
        let mut call_proposals = Vec::new();
        let allow_proposal_dispatch = tool_call.name == "codemode" && idx + 1 == tool_calls.len();
        let result = Box::pin(orchestrate_tool_call(
            loop_guard,
            state,
            tool_call,
            inputs,
            allow_approved_unknown_effect_execution,
            allow_approved_tool_escalation_execution,
            allow_proposal_dispatch.then_some(&mut call_proposals),
            emit,
        ))
        .await;
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(error) => {
                use crate::agent_machine::task_budget::{Exhausted, InheritedExhaustion};
                if let Some(inherited) = error.downcast_ref::<InheritedExhaustion>() {
                    let remaining =
                        super::task_budget::unfinished_calls(&state.machine, &tool_calls[idx..]);
                    let paused = super::task_budget::pause_inherited(
                        state,
                        inherited,
                        Some(crate::agent_machine::PendingToolReplayBatch {
                            tool_calls: remaining,
                            resume_with_generation: !inputs.explicit_command,
                        }),
                        emit,
                    )
                    .await?;
                    return Ok(if paused {
                        ToolBatchOrchestratorOutcome::PauseTurn
                    } else {
                        ToolBatchOrchestratorOutcome::EndTurn {
                            surfaces_refreshed: false,
                        }
                    });
                }
                if let Some(exhausted) = error.downcast_ref::<Exhausted>() {
                    if let Some(outcome) = super::task_budget::handle_tool_batch_exhaustion(
                        state,
                        exhausted,
                        &tool_calls[idx..],
                        !inputs.explicit_command,
                        inputs.cancel,
                        emit,
                    )
                    .await?
                    {
                        return Ok(outcome);
                    }
                    continue;
                }
                return Err(error);
            }
        };
        match outcome {
            ToolOrchestratorOutcome::ContinueToolBatch {
                refresh_context: call_refresh,
            } => {
                if !call_proposals.is_empty() {
                    deferred_proposals.push(codemode_proposals::PendingCodemodeProposalBatch {
                        parent_call_id: tool_call.id.clone(),
                        proposals: call_proposals,
                    });
                }
                refresh_context |= call_refresh;
                idx += 1;
                if handle_queued_steering_inputs(
                    &mut state.machine,
                    &state.environment,
                    writer,
                    inputs.cancel,
                    &tool_calls[idx..],
                    inputs.steering_broker,
                    emit,
                )
                .await?
                {
                    if !deferred_proposals.is_empty() {
                        codemode_proposals::record_skipped_proposals_due_to_steering(
                            state,
                            deferred_proposals,
                            emit,
                        )
                        .await;
                    }
                    return Ok(ToolBatchOrchestratorOutcome::ContinueTurnLoop {
                        refresh_context: true,
                    });
                }
            }
            ToolOrchestratorOutcome::PauseTurn => {
                if let Some(pending) = state.machine.pending_confirmation() {
                    if replays_tool_calls(&pending.checkpoint_type) {
                        codemode_proposals::retain_and_persist_pause_batch(
                            state,
                            &tool_calls[idx..],
                        )
                        .await;
                    } else if pending.checkpoint_type
                        == crate::approval::SERVICE_ACTIVATION_CHECKPOINT_TYPE
                        && idx + 1 < tool_calls.len()
                    {
                        super::service_activation_tool::record_skipped_trailing_tool_calls(
                            &mut state.machine,
                            &tool_calls[idx + 1..],
                            emit,
                        )
                        .await;
                    } else if pending.checkpoint_type
                        == crate::approval::PACKAGE_STAGE_CHECKPOINT_TYPE
                        && idx + 1 < tool_calls.len()
                    {
                        super::package_control_tool::record_skipped_trailing_tool_calls(
                            &mut state.machine,
                            &tool_calls[idx + 1..],
                            emit,
                        )
                        .await;
                    }
                }
                return Ok(ToolBatchOrchestratorOutcome::PauseTurn);
            }
            ToolOrchestratorOutcome::EndTurn => {
                return Ok(ToolBatchOrchestratorOutcome::EndTurn {
                    surfaces_refreshed: false,
                });
            }
        }
    }

    if !deferred_proposals.is_empty()
        && let Some(outcome) = codemode_proposals::dispatch_proposal_batches(
            loop_guard,
            state,
            deferred_proposals,
            inputs,
            writer,
            emit,
        )
        .await?
    {
        return Ok(match outcome {
            ToolBatchOrchestratorOutcome::ContinueTurnLoop {
                refresh_context: prop_refresh,
            } => ToolBatchOrchestratorOutcome::ContinueTurnLoop {
                refresh_context: refresh_context | prop_refresh,
            },
            other => other,
        });
    }

    if let Some(msg) = loop_guard.after_tool_batch() {
        return finish_loop_guard_end_turn(state, msg, emit).await;
    }

    Ok(ToolBatchOrchestratorOutcome::ContinueTurnLoop { refresh_context })
}

#[cfg(test)]
pub(super) use tests::handle_runtime_op;

async fn handle_runtime_op_with_writer<E, F>(
    state: &mut RuntimeLoopState,
    op: Op,
    tape_writer: &mut Option<NamespaceTapeWriter>,
    emit: &mut E,
) -> Result<RuntimeOpAction>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    match op {
        Op::CompactWithOptions { focus } => {
            *tape_writer = Some(state.agent_files().begin_tape_generation().await?);
            let runtime = compaction_runtime(state);
            super::compaction::maybe_compact_context_for_request(
                runtime,
                emit,
                super::compaction::CompactionRequest::manual(focus),
            )
            .await?;
            Ok(RuntimeOpAction::NoTurn)
        }
        op => {
            handle_non_compaction_runtime_op(submission_runtime(state), op, tape_writer, emit).await
        }
    }
}

pub(super) async fn run_deferred_runtime_action_with_cancel(
    state: &mut RuntimeLoopState,
    action: DeferredRuntimeAction,
    cancel: &CancellationToken,
) -> DeferredRuntimeActionExit {
    let generation = state.environment.generation();
    super::turn_memory::run_deferred_runtime_action_with_cancel(generation, action, cancel).await
}

#[cfg(test)]
pub(crate) mod tests;
