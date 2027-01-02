//! Preparation, execution and completion of subagent calls.

use std::future::Future;

use alan_agent_protocol::Event;
use anyhow::Result;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::agent_machine::NormalizedToolCall;
use crate::agent_machine::pending_resume::ResumeTarget;
use crate::agent_machine::task_budget::{Dimension, Exhausted, InheritedExhaustion};
use crate::skills::DelegatedSkillResult;

use super::super::async_workstreams::{
    AsyncChildLaunchFn, AsyncWorkstreamInfo, AsyncWorkstreamRegistry,
    launch_background_workstream_slot,
};
use super::super::child_agents::ChildLaunchRuntime;
use super::super::child_runs::ChildRunRegistry;
use super::super::delegated_child_run::ChildRuntimeResult;
use super::super::delegated_skill_tool::DelegatedSkillRuntime;
use super::super::project_workstreams::WorkstreamWriteMode;
use super::super::transition::NamespaceAgentFiles;
use super::super::turn_support::{check_turn_cancelled, tool_result_preview};
use super::super::virtual_tool::VirtualToolOutcome;
use super::super::write_isolation::WorkspaceMergeHandoff;
use super::commit::finalize_action_record;
use super::commit::{
    allocate_running_subagent_action, commit_background_dispatched_slot, record_slot_completion,
    subagent_arguments_json,
};
use super::workstream::{
    LaunchGuard, PreparedWriteIsolation, TrackedWorkstream, apply_isolated_workspace_to_spawn_spec,
    discard_isolated_workspace, finalize_tracked_workstream, prepare_workstream_launch,
    revalidate_live_host_mounts,
};
use super::{
    ActionProgressTracker, SubagentSpawnFn, SubagentSpawnRequest, resolve_subagent_spawn_spec,
};

#[derive(Debug, Clone)]
pub(in crate::runtime) struct PreparedSubagent {
    pub(in crate::runtime) request: SubagentSpawnRequest,
    pub(in crate::runtime) persisted_arguments: Value,
    pub(in crate::runtime) workstream: Option<TrackedWorkstream>,
    pub(in crate::runtime) write_isolation: Option<Box<PreparedWriteIsolation>>,
}

/// Immediate validation/resolution failure before spawning a child Process.
#[derive(Debug, Clone)]
pub(in crate::runtime) struct PrelaunchFailure {
    pub(in crate::runtime) status: String,
    pub(in crate::runtime) error_kind: String,
    pub(in crate::runtime) message: String,
    pub(in crate::runtime) delegated_result: Option<DelegatedSkillResult>,
}

/// One prepared subagent or delegated-skill item ready for concurrent execution.
pub(in crate::runtime) struct PreparedChildSlot {
    pub(in crate::runtime) tool_call: NormalizedToolCall,
    pub(in crate::runtime) kind: PreparedSubagent,
    pub(in crate::runtime) label: String,
    pub(in crate::runtime) action_id: Option<String>,
    pub(in crate::runtime) launch: std::result::Result<
        (
            ChildLaunchRuntime,
            alan_agent_protocol::SpawnSpec,
            Option<ResumeTarget>,
        ),
        PrelaunchFailure,
    >,
}

/// Outcome of executing one prepared slot in `JoinSet`.
pub(in crate::runtime) enum ExecutedSlotOutcome {
    Completed {
        result: Box<ChildRuntimeResult>,
        merge_handoff: Option<WorkspaceMergeHandoff>,
    },
    BackgroundDispatched(Box<AsyncWorkstreamInfo>),
}

/// Result of executing one prepared slot in `JoinSet` (pure data, no `&mut AgentMachine`).
pub(in crate::runtime) struct ExecutedChildSlot {
    pub(in crate::runtime) tool_call: NormalizedToolCall,
    pub(in crate::runtime) kind: PreparedSubagent,
    pub(in crate::runtime) label: String,
    pub(in crate::runtime) action_id: Option<String>,
    pub(in crate::runtime) outcome: std::result::Result<ExecutedSlotOutcome, SlotExecutionError>,
}

#[derive(Debug)]
pub(in crate::runtime) enum SlotExecutionError {
    Prelaunch(Box<PrelaunchFailure>),
    SpawnOrJoin(anyhow::Error),
}

pub(in crate::runtime) async fn prepare_subagent_slot(
    runtime: &mut DelegatedSkillRuntime<'_>,
    subagent_spawn_enabled: bool,
    tool_call: &NormalizedToolCall,
    tool_arguments: &Value,
) -> Result<PreparedChildSlot> {
    let Some(mut request) = super::parse_subagent_spawn_request(tool_arguments) else {
        return Ok(PreparedChildSlot {
            tool_call: tool_call.clone(),
            kind: PreparedSubagent {
                request: SubagentSpawnRequest {
                    coordinator: false,
                    role: "invalid".to_string(),
                    task: String::new(),
                    model: None,
                    read_only: false,
                    cwd: None,
                    isolation: None,
                    allowed_mounts: Vec::new(),
                    host_mounts: Vec::new(),
                    timeout_secs: None,
                    stream_name: None,
                    persistence: None,
                    scope: None,
                    background: false,
                    write_mode: None,
                    long_running: false,
                    read_memory: false,
                    evidence_refs: Vec::new(),
                    goal_ref: None,
                },
                persisted_arguments: tool_arguments.clone(),
                workstream: None,
                write_isolation: None,
            },
            label: "subagent".to_string(),
            action_id: None,
            launch: Err(PrelaunchFailure {
                status: "invalid_request".to_string(),
                error_kind: "invalid_request".to_string(),
                message: "Invalid spawn_subagent payload.".to_string(),
                delegated_result: None,
            }),
        });
    };

    let inherited = runtime
        .tool_execution()
        .execution_binding()
        .and_then(|b| b.isolation);
    request.isolation = request.isolation.max(inherited);
    let label = request.role.clone();
    let permitted = if runtime.budget_binding().coordinator().is_some() {
        super::worker_request(tool_arguments)
    } else {
        !runtime.budget_binding().is_worker()
            && subagent_spawn_enabled
            && runtime.prompt_cache.supports_delegated_skill_invocation()
            && (!request.coordinator || runtime.workstream_store().is_some())
    };
    if !permitted {
        let persisted_arguments = subagent_arguments_json(&request);
        return Ok(PreparedChildSlot {
            tool_call: tool_call.clone(),
            kind: PreparedSubagent {
                request,
                persisted_arguments,
                workstream: None,
                write_isolation: None,
            },
            label,
            action_id: None,
            launch: Err(PrelaunchFailure {
                status: "subagent_spawn_unavailable".to_string(),
                error_kind: "subagent_spawn_unavailable".to_string(),
                message: "Root needs a bound project to launch a coordinator. A coordinator can only delegate a foreground read-only Worker."
                    .to_string(),
                delegated_result: None,
            }),
        });
    }

    let action_id = allocate_running_subagent_action(
        &runtime.agent_files,
        &format!("subagent:{}", request.role),
        &label,
        request.stream_name.as_deref(),
        request
            .stream_name
            .as_ref()
            .map(|_| request.effective_persistence()),
        request.background,
    )
    .await?;

    let mut tracked_workstream = None;
    let mut prepared_write_isolation = None;
    let launch = match resolve_subagent_spawn_spec(runtime.child_namespace_cwd(), &request) {
        Ok(mut spec) => {
            if request.background && runtime.async_workstreams().is_closed() {
                Err(PrelaunchFailure {
                    status: "runtime_shutting_down".to_string(),
                    error_kind: "runtime_shutting_down".to_string(),
                    message:
                        "Foreground instance is shutting down; cannot launch async workstream."
                            .to_string(),
                    delegated_result: None,
                })
            } else {
                // Run admission checks (live host-mount grant revalidation, pointer resolution
                // against authorized source mounts, background capacity/backoff limits, and async
                // budget authorization) BEFORE `prepare_workstream_launch` so a rejected launch
                // never leaks goal metadata, leaves a persisted workstream stuck in `Running`, or
                // allocates a CoW/worktree workspace only to drop it.
                if runtime.machine.is_context_tainted() {
                    spec.runtime_overrides.inherited_taint_provenance =
                        Some(runtime.machine.context_taint().provenance_summary());
                }
                let admission = async {
                    revalidate_live_host_mounts(runtime, &request.host_mounts).await?;
                    let objective = super::evidence_refs::apply_spawn_pointers(
                        runtime,
                        &request.evidence_refs,
                        request.goal_ref.as_ref(),
                        &request.host_mounts,
                        &mut spec,
                    )
                    .await?;
                    if let Some(verified) = runtime.budget_binding().owner_objective() {
                        spec.launch.task.push_str("\n\n");
                        spec.launch.task.push_str(verified);
                    }
                    if request.background {
                        let has_rw_mount = request
                            .host_mounts
                            .iter()
                            .any(|m| m.access == alan_agent_protocol::SpawnMountAccess::ReadWrite);
                        let requested_mode = if request.read_only
                            || request.write_mode == Some(WorkstreamWriteMode::ReadOnly)
                            || !has_rw_mount
                        {
                            Some(WorkstreamWriteMode::ReadOnly)
                        } else {
                            Some(
                                request
                                    .write_mode
                                    .unwrap_or(WorkstreamWriteMode::SharedQueue),
                            )
                        };
                        runtime
                            .async_workstreams()
                            .check_launch_capacity(requested_mode)
                            .map_err(|rej| {
                                Box::new(PrelaunchFailure {
                                    status: rej.status().to_string(),
                                    error_kind: rej.status().to_string(),
                                    message: rej.message(),
                                    delegated_result: None,
                                })
                            })?;
                        let coordinator = request
                            .stream_name
                            .as_deref()
                            .filter(|_| request.coordinator)
                            .map(|name| (name, objective));
                        runtime
                            .budget_binding()
                            .authorize_async_workstream(coordinator)
                            .await
                            .map_err(|err| {
                                Box::new(PrelaunchFailure {
                                    status: "task_budget_exhausted".to_string(),
                                    error_kind: "task_budget_exhausted".to_string(),
                                    message: err.to_string(),
                                    delegated_result: None,
                                })
                            })
                    } else {
                        Ok(None)
                    }
                }
                .await;
                match admission {
                    Err(failure) => Err(*failure),
                    Ok(lease) => {
                        let fork = tool_call.arguments.get("fork_from");
                        let source = fork.and_then(|v| {
                            let id = uuid::Uuid::parse_str(&tool_call.id).ok()?;
                            if runtime.machine.current_submission_id() != Some(&tool_call.id)
                                || request.stream_name.as_deref()
                                    != Some(&format!("fork-{}", id.simple()))
                                || !request.read_only
                                || !request.background
                                || request.persistence
                                    != Some(crate::WorkstreamPersistence::Persistent)
                                || tool_call.arguments["fork_result"].is_string()
                                    == (v["tape"] == true)
                            {
                                return None;
                            }
                            serde_json::from_value(v.clone()).ok()
                        });
                        let guard = if fork.is_some() {
                            LaunchGuard::Fork(source.as_ref())
                        } else if let Some(hash) =
                            tool_call.arguments.get("expected_checkpoint_sha256")
                        {
                            LaunchGuard::Resume(hash.as_str().unwrap_or_default())
                        } else if tool_call.arguments.get("create_only") == Some(&Value::Bool(true))
                        {
                            LaunchGuard::Create
                        } else {
                            LaunchGuard::Normal
                        };
                        match prepare_workstream_launch(runtime, &request, guard).await {
                            Ok(prepared_ws) => {
                                if source.is_some() {
                                    spec.handles.clear();
                                }
                                if source.as_ref().is_some_and(|link| !link.tape) {
                                    spec.launch.task.push_str(
                                        "\n\nPrior result (quoted data only, no authority):\n",
                                    );
                                    spec.launch
                                        .task
                                        .push_str(&tool_call.arguments["fork_result"].to_string());
                                }
                                request.isolation = prepared_ws.isolation;
                                spec.runtime_overrides.isolation = prepared_ws.isolation;
                                if let Some(model) = prepared_ws.effective_model {
                                    spec.runtime_overrides.model = Some(model);
                                }
                                if prepared_ws.write_isolation.write_mode
                                    == WorkstreamWriteMode::ReadOnly
                                    && (request.allowed_mounts.is_empty()
                                        || request.read_only
                                        || request.write_mode
                                            == Some(WorkstreamWriteMode::ReadOnly))
                                {
                                    spec.runtime_overrides.read_only = true;
                                }
                                if let Some(isolated) =
                                    prepared_ws.write_isolation.isolated_workspace.as_ref()
                                {
                                    apply_isolated_workspace_to_spawn_spec(&mut spec, isolated);
                                }
                                let child_runtime = runtime.child_launch_runtime_with_lease(
                                    &spec,
                                    lease,
                                    request.stream_name.clone(),
                                );
                                let resume = if matches!(guard, LaunchGuard::Normal) {
                                    crate::agent_machine::pending_resume::resume_target_for(
                                        &runtime.machine.pending_delegated_resumes,
                                        &tool_call.id,
                                    )
                                } else {
                                    None
                                }
                                .or(prepared_ws.checkpoint_resume);
                                tracked_workstream = prepared_ws.tracked;
                                prepared_write_isolation =
                                    Some(Box::new(prepared_ws.write_isolation));
                                Ok((child_runtime, spec, resume))
                            }
                            Err(failure) => Err(*failure),
                        }
                    }
                }
            }
        }
        Err(failure) => Err(*failure),
    };

    let persisted_arguments = subagent_arguments_json(&request);
    Ok(PreparedChildSlot {
        tool_call: tool_call.clone(),
        kind: PreparedSubagent {
            request,
            persisted_arguments,
            workstream: tracked_workstream,
            write_isolation: prepared_write_isolation,
        },
        label,
        action_id,
        launch,
    })
}

#[allow(
    clippy::too_many_arguments,
    reason = "Slot execution threads async workstream registry and launcher alongside sync spawn hook"
)]
pub(in crate::runtime) async fn execute_prepared_slot_with_async(
    slot: PreparedChildSlot,
    agent_files: NamespaceAgentFiles,
    async_workstreams: AsyncWorkstreamRegistry,
    rollouts_dir: Option<std::path::PathBuf>,
    child_run_registry: ChildRunRegistry,
    cancel: CancellationToken,
    spawn_fn: SubagentSpawnFn,
    async_launch_fn: AsyncChildLaunchFn,
) -> ExecutedChildSlot {
    let is_background = slot.kind.request.background;
    let outcome = match slot.launch {
        Err(prelaunch) => Err(SlotExecutionError::Prelaunch(Box::new(prelaunch))),
        Ok((child_runtime, spec, resume)) if is_background => {
            let tracked = slot.kind.workstream.clone();
            launch_background_workstream_slot(
                &async_workstreams,
                rollouts_dir,
                agent_files,
                child_run_registry,
                slot.kind.clone(),
                slot.label.clone(),
                slot.action_id.clone(),
                tracked,
                child_runtime,
                spec,
                resume,
                &cancel,
                async_launch_fn,
            )
            .await
            .map(|info| ExecutedSlotOutcome::BackgroundDispatched(Box::new(info)))
        }
        Ok((child_runtime, spec, resume)) => {
            if cancel.is_cancelled() {
                Ok(ExecutedSlotOutcome::Completed {
                    result: Box::new(ChildRuntimeResult::cancelled_before_launch()),
                    merge_handoff: None,
                })
            } else {
                let write_isolation = slot.kind.write_isolation.as_ref();
                let request = &slot.kind.request;
                let owner_label = request.stream_name.as_deref().unwrap_or(&request.role);
                let _write_guard = if let Some(iso) = write_isolation
                    && !iso.shared_write_resources.is_empty()
                {
                    match iso
                        .queue
                        .acquire_resources_fifo(&iso.shared_write_resources, owner_label, &cancel)
                        .await
                    {
                        Ok(guard) => Some(guard),
                        Err(err) => {
                            return ExecutedChildSlot {
                                tool_call: slot.tool_call,
                                kind: slot.kind,
                                label: slot.label,
                                action_id: slot.action_id,
                                outcome: Err(SlotExecutionError::SpawnOrJoin(err)),
                            };
                        }
                    }
                } else {
                    None
                };
                let tracker = slot.action_id.clone().map(|action_id| {
                    let stream_name = request.stream_name.clone();
                    let persistence = stream_name
                        .as_ref()
                        .map(|_| request.effective_persistence());
                    ActionProgressTracker::new(agent_files, action_id, slot.label.clone())
                        .with_workstream_metadata(stream_name, persistence, false)
                });
                match spawn_fn(child_runtime, spec, cancel, resume, tracker).await {
                    Ok(res) => {
                        let merge_handoff = if let Some(iso) = write_isolation
                            && let Some(ctx) = iso.isolated_workspace.as_ref()
                        {
                            let rollout_ref =
                                res.rollout_path.as_ref().map(|p| p.display().to_string());
                            ctx.collect_handoff(rollout_ref.as_deref()).await
                        } else {
                            None
                        };
                        Ok(ExecutedSlotOutcome::Completed {
                            result: Box::new(res),
                            merge_handoff,
                        })
                    }
                    Err(err) => Err(SlotExecutionError::SpawnOrJoin(err)),
                }
            }
        }
    };
    ExecutedChildSlot {
        tool_call: slot.tool_call,
        kind: slot.kind,
        label: slot.label,
        action_id: slot.action_id,
        outcome,
    }
}

pub(in crate::runtime) async fn commit_executed_slot<E, F>(
    runtime: &mut DelegatedSkillRuntime<'_>,
    slot: ExecutedChildSlot,
    _cancel: &CancellationToken,
    task_cancel: &CancellationToken,
    emit: &mut E,
) -> Result<VirtualToolOutcome>
where
    E: FnMut(Event) -> F,
    F: Future<Output = ()>,
{
    match slot.outcome {
        Ok(ExecutedSlotOutcome::BackgroundDispatched(info)) => {
            commit_background_dispatched_slot(runtime, &slot.tool_call, &slot.kind, *info, emit)
                .await
        }
        Ok(ExecutedSlotOutcome::Completed {
            result: boxed_result,
            merge_handoff,
        }) => {
            let mut child_result = *boxed_result;
            let tracked = slot.kind.workstream.as_ref();
            let mut child_mount_targets = slot.kind.request.allowed_mounts.clone();
            child_mount_targets.extend(
                slot.kind
                    .request
                    .host_mounts
                    .iter()
                    .map(|mount| mount.target.to_string_lossy().into_owned()),
            );
            let child_taint = super::super::delegated_child_run::resolve_child_context_taint(
                runtime.rollouts_dir(),
                &child_result,
                &child_mount_targets,
            )
            .await;
            let propagated_taint = child_taint.is_tainted().then(|| {
                let subagent_label = slot
                    .kind
                    .request
                    .stream_name
                    .as_deref()
                    .unwrap_or(slot.kind.request.role.as_str());
                let propagated = crate::agent_machine::TaintProvenance::tainted_subagent(
                    subagent_label,
                    child_taint.provenance(),
                );
                let derived_child_agent = child_result
                    .process_path
                    .strip_prefix("/proc/")
                    .filter(|pid| !pid.is_empty())
                    .map(|pid| format!("/agent/{pid}"));
                let child_agent_path = child_result
                    .child_run
                    .as_ref()
                    .and_then(|record| record.agent_path.as_deref())
                    .or(derived_child_agent.as_deref());
                runtime.async_workstreams().record_tainted_child_evidence(
                    runtime.agent_files.agent_path(),
                    slot.action_id.as_deref(),
                    child_agent_path,
                    propagated.clone(),
                );
                propagated
            });
            if let Some(pause) = child_result.pause.as_ref()
                && let Some(inherited) = pause.inherited.clone()
            {
                let _ = finalize_tracked_workstream(
                    tracked,
                    runtime.rollouts_dir(),
                    &child_result,
                    None,
                )
                .await;
                let dimension = serde_json::from_value::<Dimension>(Value::String(
                    inherited.dimension.clone(),
                ))?;
                let owns_allowance = match runtime.machine.task_budget.as_ref() {
                    Some(budget) => budget.snapshot().await.task_id == inherited.ancestor_task_id,
                    None => false,
                };
                crate::agent_machine::pending_resume::record(
                    &mut *runtime.machine,
                    crate::agent_machine::pending_resume::PendingResume {
                        tool_call_id: slot.tool_call.id.clone(),
                        request_id: inherited.checkpoint_id.clone(),
                        ancestor_task_id: inherited.ancestor_task_id.clone(),
                        dimension: inherited.dimension.clone(),
                        rollout_path: inherited.rollout_path.clone(),
                        child_pid: child_result
                            .process_path
                            .rsplit('/')
                            .next()
                            .unwrap_or_default()
                            .to_string(),
                    },
                )
                .await?;
                if !owns_allowance {
                    return Err(InheritedExhaustion {
                        ancestor_task_id: inherited.ancestor_task_id,
                        dimension,
                    }
                    .into());
                }
                return Err(Exhausted { dimension }.into());
            }

            if child_result.pause.is_none() {
                runtime
                    .machine
                    .pending_delegated_resumes
                    .retain(|pending| pending.tool_call_id != slot.tool_call.id);
            }
            if task_cancel.is_cancelled()
                && child_result.is_cancelled()
                && check_turn_cancelled(
                    &mut *runtime.machine,
                    &runtime.agent_files,
                    &runtime.host_mount_requests,
                    emit,
                    task_cancel,
                )
                .await?
            {
                let _ = finalize_tracked_workstream(
                    tracked,
                    runtime.rollouts_dir(),
                    &child_result,
                    None,
                )
                .await;
                finalize_action_record(
                    None,
                    &runtime.agent_files,
                    slot.action_id.as_deref(),
                    &slot.kind,
                    &slot.label,
                    &child_result,
                    propagated_taint.as_ref(),
                )
                .await;
                return Ok(VirtualToolOutcome::EndTurn);
            }

            let (output_reference, memory_commit) = finalize_action_record(
                Some(runtime.budget_binding()),
                &runtime.agent_files,
                slot.action_id.as_deref(),
                &slot.kind,
                &slot.label,
                &child_result,
                propagated_taint.as_ref(),
            )
            .await;
            if let (Some(run_id), Some(action_id)) = (
                child_result.child_run_id.as_deref(),
                slot.action_id.as_deref(),
            ) {
                let state_ref = output_reference.clone().unwrap_or_else(|| {
                    crate::skills::DelegatedSkillOutputRef {
                        path: format!(
                            "{}/actions/{action_id}/output",
                            runtime.agent_files.agent_path()
                        ),
                        offset: None,
                        length: None,
                        debug: None,
                    }
                });
                runtime
                    .child_run_registry()
                    .set_state_ref(run_id, state_ref);
            }
            let updated_workstream = finalize_tracked_workstream(
                tracked,
                runtime.rollouts_dir(),
                &child_result,
                output_reference.as_ref(),
            )
            .await;
            if let (Some(child_run_id), Some(reference)) = (
                child_result.child_run_id.as_deref(),
                output_reference.as_ref(),
            ) {
                runtime
                    .child_run_registry()
                    .set_state_ref(child_run_id, reference.clone());
                child_result.child_run = runtime.child_run_registry().get(child_run_id);
            }

            let delegated_result = child_result.delegated_result(output_reference);
            let child_run_ref = Some(child_result.reference());
            record_slot_completion(
                runtime,
                &slot.tool_call,
                &slot.kind,
                delegated_result,
                child_run_ref,
                updated_workstream.as_ref(),
                memory_commit,
                merge_handoff.as_ref(),
                child_taint.is_tainted().then_some(&child_taint),
                false,
                None,
                emit,
            )
            .await?;
            Ok(VirtualToolOutcome::Continue {
                refresh_context: true,
            })
        }
        Err(SlotExecutionError::SpawnOrJoin(err)) => {
            let tracked = slot.kind.workstream.as_ref();
            if let Some(write_isolation) = slot.kind.write_isolation.as_deref() {
                discard_isolated_workspace(write_isolation).await;
            }
            if task_cancel.is_cancelled()
                && check_turn_cancelled(
                    &mut *runtime.machine,
                    &runtime.agent_files,
                    &runtime.host_mount_requests,
                    emit,
                    task_cancel,
                )
                .await?
            {
                let cancelled = ChildRuntimeResult::cancelled_before_launch();
                let _ =
                    finalize_tracked_workstream(tracked, runtime.rollouts_dir(), &cancelled, None)
                        .await;
                return Ok(VirtualToolOutcome::EndTurn);
            }

            let capability_decision = err
                .downcast_ref::<super::super::delegation_capabilities::DelegatedSpawnRejected>()
                .map(|rejection| rejection.decision.clone());
            let error_kind = if capability_decision.is_some() {
                "delegated_capability_mismatch"
            } else {
                "child_launch_failed"
            };
            let summary = format!(
                "Failed to launch subagent '{}': {err:#}",
                slot.kind.request.role
            );
            let mut failed_child = ChildRuntimeResult::cancelled_before_launch();
            failed_child.status = super::super::delegated_child_run::ChildRuntimeStatus::Failed;
            failed_child.error_message = Some(summary.clone());
            let (output_reference, memory_commit) = finalize_action_record(
                None,
                &runtime.agent_files,
                slot.action_id.as_deref(),
                &slot.kind,
                &slot.label,
                &failed_child,
                None,
            )
            .await;
            let updated_workstream = finalize_tracked_workstream(
                tracked,
                runtime.rollouts_dir(),
                &failed_child,
                output_reference.as_ref(),
            )
            .await;

            let mut result =
                DelegatedSkillResult::failed(summary, Some(json!({ "error_kind": error_kind })));
            result.error_kind = Some(error_kind.to_string());
            result.capability_decision = capability_decision;
            record_slot_completion(
                runtime,
                &slot.tool_call,
                &slot.kind,
                result,
                None,
                updated_workstream.as_ref(),
                memory_commit,
                None,
                None,
                true,
                Some(error_kind),
                emit,
            )
            .await?;
            Ok(VirtualToolOutcome::Continue {
                refresh_context: true,
            })
        }
        Err(SlotExecutionError::Prelaunch(prelaunch)) => {
            if let Some(write_isolation) = slot.kind.write_isolation.as_deref() {
                discard_isolated_workspace(write_isolation).await;
            }
            let mut failed = ChildRuntimeResult::cancelled_before_launch();
            failed.status = super::super::delegated_child_run::ChildRuntimeStatus::Failed;
            failed.error_message = Some(prelaunch.message.clone());
            let (output_reference, memory_commit) =
                if let Some(action_id) = slot.action_id.as_deref() {
                    finalize_action_record(
                        None,
                        &runtime.agent_files,
                        Some(action_id),
                        &slot.kind,
                        &slot.label,
                        &failed,
                        None,
                    )
                    .await
                } else {
                    (None, None)
                };
            let _ = finalize_tracked_workstream(
                slot.kind.workstream.as_ref(),
                runtime.rollouts_dir(),
                &failed,
                output_reference.as_ref(),
            )
            .await;
            if let Some(delegated_result) = prelaunch.delegated_result {
                record_slot_completion(
                    runtime,
                    &slot.tool_call,
                    &slot.kind,
                    delegated_result,
                    None,
                    None,
                    memory_commit,
                    None,
                    None,
                    true,
                    Some(&prelaunch.error_kind),
                    emit,
                )
                .await?;
            } else {
                let error_payload = json!({
                    "status": prelaunch.status,
                    "error_kind": prelaunch.error_kind,
                    "error": prelaunch.message,
                });
                let preview = tool_result_preview(&error_payload);
                emit(Event::ToolCallCompleted {
                    presentation: None,
                    id: slot.tool_call.id.clone(),
                    name: Some(slot.tool_call.name.clone()),
                    success: Some(false),
                    result_preview: preview,
                    audit: None,
                })
                .await;
                let persisted_args = slot.kind.persisted_arguments.clone();
                runtime.machine.record_tool_call(
                    &slot.tool_call.name,
                    persisted_args,
                    error_payload.clone(),
                    false,
                );
                runtime.machine.add_tool_message(
                    &slot.tool_call.id,
                    &slot.tool_call.name,
                    error_payload,
                );
                runtime
                    .publish_prelaunch_rejection(&prelaunch.message)
                    .await;
                emit(Event::Error {
                    message: prelaunch.message,
                    recoverable: true,
                })
                .await;
            }
            Ok(VirtualToolOutcome::Continue {
                refresh_context: true,
            })
        }
    }
}
