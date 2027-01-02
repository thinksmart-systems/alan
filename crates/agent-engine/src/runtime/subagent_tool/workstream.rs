//! Named workstream lifecycle, live grant/budget revalidation, and checkpoint tracking.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use alan_agent_protocol::{SpawnHostMount, SpawnMountAccess};
use tracing::warn;

use crate::agent_machine::pending_resume::ResumeTarget;
use crate::agent_machine::task_budget::Phase;
use crate::rollout::RolloutItem;
use crate::skills::DelegatedSkillOutputRef;

use super::super::delegated_child_run::{ChildRuntimeResult, ChildRuntimeStatus};
use super::super::delegated_skill_tool::DelegatedSkillRuntime;
use super::super::project_startup::ProjectWorkstreamStoreRef;
use super::super::project_workstreams::{
    StreamLeaseAcquireResult, StreamLeaseGuard, StreamLeaseHolderKind, WorkstreamPersistence,
    WorkstreamRecord, WorkstreamState, WorkstreamWriteMode, load_workstream_record,
    resume_workstream, upsert_workstream,
};
use super::super::write_isolation::{
    IsolatedSourceMode, IsolatedWorkspaceAllocation, IsolatedWorkspaceRequest, OpaqueResourcePath,
    SharedWriteQueueRegistry, WorkspaceIsolationPort, WorkspaceMergeHandoff,
    resolve_effective_write_mode_with_resources, resolve_write_resources,
};
use super::SubagentSpawnRequest;
use super::batch::PrelaunchFailure;

/// Parent binding captured before dispatch. The child neither selects a domain nor
/// needs read access to propose a memory for Root to review and persist.
#[derive(Debug, Clone)]
pub(super) struct WorkstreamMemory {
    pub(super) backing: PathBuf,
    pub(super) cwd: PathBuf,
}

impl WorkstreamMemory {
    fn for_parent(runtime: &DelegatedSkillRuntime<'_>) -> Option<Self> {
        Some(Self {
            backing: runtime.memory_store_backing()?.to_owned(),
            cwd: runtime.child_namespace_cwd().to_owned(),
        })
    }
}

/// Workstream metadata carried on a prepared/executed `spawn_subagent` slot.
#[derive(Debug, Clone)]
pub(in crate::runtime) struct TrackedWorkstream {
    pub(super) memory: Option<WorkstreamMemory>,
    pub(in crate::runtime) store: ProjectWorkstreamStoreRef,
    pub(in crate::runtime) name: String,
    pub(in crate::runtime) persistence: WorkstreamPersistence,
    #[allow(
        dead_code,
        reason = "RAII per-stream lease guard held alive for the duration of the tracked workstream"
    )]
    pub(in crate::runtime) lease: Option<Arc<StreamLeaseGuard>>,
}

/// Allocated isolated workspace handle held during child execution and finalized on completion.
#[derive(Debug, Clone)]
pub(in crate::runtime) struct IsolatedWorkspaceContext {
    pub(in crate::runtime) port: Arc<dyn WorkspaceIsolationPort>,
    pub(in crate::runtime) allocation: IsolatedWorkspaceAllocation,
    pub(in crate::runtime) workstream_name: String,
    pub(in crate::runtime) why: String,
    pub(in crate::runtime) replaced_mount_target: PathBuf,
}

impl IsolatedWorkspaceContext {
    pub(in crate::runtime) async fn collect_handoff(
        &self,
        rollout_ref: Option<&str>,
    ) -> Option<WorkspaceMergeHandoff> {
        match self
            .port
            .collect_handoff(
                &self.allocation,
                &self.workstream_name,
                rollout_ref,
                &self.why,
            )
            .await
        {
            Ok(handoff) => Some(handoff),
            Err(error) => {
                warn!(
                    workspace_ref = %self.allocation.workspace_ref,
                    %error,
                    "Failed to collect isolated workspace merge handoff"
                );
                None
            }
        }
    }
}

/// Tiered write-isolation plan resolved before spawning a child Agent Process.
#[derive(Debug, Clone)]
pub(in crate::runtime) struct PreparedWriteIsolation {
    pub(in crate::runtime) write_mode: WorkstreamWriteMode,
    pub(in crate::runtime) queue: SharedWriteQueueRegistry,
    pub(in crate::runtime) shared_write_resources: Vec<OpaqueResourcePath>,
    pub(in crate::runtime) isolated_workspace: Option<IsolatedWorkspaceContext>,
}

/// Prepared workstream resolution before spawning a child Agent Process.
#[derive(Debug, Clone)]
pub(in crate::runtime) struct PreparedWorkstreamLaunch {
    pub(in crate::runtime) tracked: Option<TrackedWorkstream>,
    pub(in crate::runtime) checkpoint_resume: Option<ResumeTarget>,
    pub(in crate::runtime) isolation: Option<alan_agent_protocol::ExecutionIsolation>,
    pub(in crate::runtime) effective_model: Option<String>,
    pub(in crate::runtime) write_isolation: PreparedWriteIsolation,
}

fn prelaunch_err(code: &str, message: impl Into<String>) -> Box<PrelaunchFailure> {
    Box::new(PrelaunchFailure {
        status: code.to_string(),
        error_kind: code.to_string(),
        message: message.into(),
        delegated_result: None,
    })
}

/// Revalidate live Host Mount grants against `/mnt/host-mount/grants` and `ToolExecutionAuthority`.
pub(in crate::runtime) async fn revalidate_live_host_mounts(
    runtime: &DelegatedSkillRuntime<'_>,
    host_mounts: &[SpawnHostMount],
) -> std::result::Result<(), Box<PrelaunchFailure>> {
    if host_mounts.is_empty() {
        return Ok(());
    }

    match runtime
        .host_mount_requests
        .validate_live_grants(host_mounts)
        .await
    {
        Ok(Some(reason)) => return Err(prelaunch_err("grant_revoked", reason)),
        Ok(None) => {}
        Err(err) => {
            return Err(prelaunch_err(
                "grant_validation_failed",
                format!("Failed to revalidate live Host Mount grants: {err}"),
            ));
        }
    }

    if let Some(reason) = runtime
        .tool_execution()
        .validate_live_host_mounts(host_mounts)
    {
        return Err(prelaunch_err("grant_revoked", reason));
    }

    Ok(())
}

/// Recheck launch conditions under the lease. The orchestrator has already
/// charged this Tool attempt, so equality at the Tool limit is valid. The
/// next admission must still go through TaskBudget::reserve.
pub(in crate::runtime) async fn revalidate_live_task_budget(
    runtime: &DelegatedSkillRuntime<'_>,
) -> std::result::Result<(), Box<PrelaunchFailure>> {
    if runtime.machine.task_budget_wait.is_some() || runtime.machine.inherited_budget_wait.is_some()
    {
        return Err(prelaunch_err(
            "task_budget_exhausted",
            "Cannot resume workstream while task_budget is paused awaiting extension.",
        ));
    }

    let Some(budget) = runtime.machine.task_budget.as_ref() else {
        return Ok(());
    };
    let snapshot = budget.snapshot().await;
    let time_exhausted = snapshot
        .limits
        .execution_seconds
        .is_some_and(|secs| snapshot.elapsed_millis >= secs.get().saturating_mul(1000));
    if matches!(snapshot.phase, Phase::Paused | Phase::Completed)
        || time_exhausted
        || snapshot.tool_calls > snapshot.limits.tool_calls.get()
        || snapshot.model_calls >= snapshot.limits.model_calls.get()
    {
        return Err(prelaunch_err(
            "task_budget_exhausted",
            "Cannot resume workstream because live task_budget has no remaining allowance.",
        ));
    }

    Ok(())
}

/// Additional caller preconditions can only narrow an otherwise valid spawn.
#[derive(Clone, Copy)]
pub(super) enum LaunchGuard<'a> {
    Normal,
    Create,
    Resume(&'a str),
    Fork(Option<&'a super::super::project_workstreams::ForkSource>),
}

/// Validate and transition/prepare a named workstream before spawning its child Agent Process.
pub(super) async fn prepare_workstream_launch(
    runtime: &DelegatedSkillRuntime<'_>,
    request: &SubagentSpawnRequest,
    guard: LaunchGuard<'_>,
) -> std::result::Result<PreparedWorkstreamLaunch, Box<PrelaunchFailure>> {
    revalidate_live_host_mounts(runtime, &request.host_mounts).await?;

    if matches!(guard, LaunchGuard::Fork(None)) {
        return Err(prelaunch_err(
            "invalid_request",
            "Fork needs an explicit selection.",
        ));
    }
    let create_only = matches!(guard, LaunchGuard::Create | LaunchGuard::Fork(_));
    let explicit = !matches!(guard, LaunchGuard::Normal);
    let Some(stream_name) = request.stream_name.as_deref() else {
        if explicit || request.persistence == Some(WorkstreamPersistence::Persistent) {
            return Err(prelaunch_err(
                "invalid_request",
                "Persistent workstreams require a non-empty stream_name.",
            ));
        }
        let write_isolation = prepare_write_isolation(runtime, request, None, None).await?;
        return Ok(PreparedWorkstreamLaunch {
            tracked: None,
            checkpoint_resume: None,
            isolation: request.isolation,
            effective_model: request.model.clone(),
            write_isolation,
        });
    };

    if runtime.async_workstreams().is_stream_active(stream_name) {
        return Err(prelaunch_err(
            "workstream_running",
            format!("Workstream '{stream_name}' is already running."),
        ));
    }

    let Some(store) = runtime.workstream_store().cloned() else {
        if explicit || request.persistence == Some(WorkstreamPersistence::Persistent) {
            return Err(prelaunch_err(
                "project_not_bound",
                "Persistent named workstreams require an explicitly bound non-ephemeral project.",
            ));
        }
        // Ephemeral or unbound sessions never load or mutate ledger.json for one-off runs.
        let write_isolation = prepare_write_isolation(runtime, request, None, None).await?;
        return Ok(PreparedWorkstreamLaunch {
            tracked: None,
            checkpoint_resume: None,
            isolation: request.isolation,
            effective_model: request.model.clone(),
            write_isolation,
        });
    };

    // A competing Cron run or another Host can replace the record between a
    // speculative read and lock acquisition. Resolve all launch inputs under
    // the same lease that the child will retain.
    let lease = acquire_interactive_stream_lease(&store, stream_name)?;
    let existing = load_workstream_record(&store.projects_root, &store.project_key, stream_name)
        .map_err(|err| {
            prelaunch_err(
                "workstream_store_error",
                format!("Failed to load workstream '{stream_name}': {err}"),
            )
        })?;

    // The catalog observed by a client can be arbitrarily old by the
    // time this queued input owns the lease. Never implicitly start over.
    if let LaunchGuard::Resume(expected) = guard
        && !existing.as_ref().is_some_and(|row| {
            row.version == crate::runtime::WORKSTREAM_RECORD_VERSION
                && row.name == stream_name
                && row.persistence == WorkstreamPersistence::Persistent
                && row.state == WorkstreamState::Idle
                && row.write_mode == WorkstreamWriteMode::ReadOnly
                && row.worktree_ref.is_none()
                && row.last_checkpoint_ref.is_some()
                && row.last_checkpoint_ref == row.rollout_ref
                && row.checkpoint_sha256() == Some(expected)
                && request.read_only
                && request.scope.is_none()
                && request.write_mode == Some(WorkstreamWriteMode::ReadOnly)
                && request.persistence == Some(WorkstreamPersistence::Persistent)
        })
    {
        return Err(prelaunch_err(
            "checkpoint_changed",
            "Selected work is no longer available at that read-only checkpoint.",
        ));
    }
    // Even a first launch uses the binding captured at Root startup. The
    // user could have unbound the project or changed its grant since then.
    // Another boot may have accepted and even archived this request
    // since the initial admission check. Never overwrite its evidence.
    if create_only && existing.is_some() {
        return Err(prelaunch_err(
            "workstream_exists",
            "This creation identity already has a Workstream.",
        ));
    }
    let bound = crate::load_project_binding(&store.projects_root, &store.project_key)
        .map_err(|e| prelaunch_err("workstream_store_error", e.to_string()))?;
    let bound = bound
        .filter(|b| {
            b.version == crate::runtime::PROJECT_BINDING_VERSION && b.grant_ref == store.grant_ref
        })
        .ok_or_else(|| prelaunch_err("project_not_bound", "Project changed before dispatch."))?;
    if explicit {
        let mount = runtime
            .tool_execution()
            .read_only_project_mount(&bound)
            .map_err(|_| prelaunch_err("project_not_bound", "Project grant unavailable."))?;
        if mount.as_slice() != request.host_mounts
            || mount.as_ref().map(|m| &m.target) != request.cwd.as_ref()
        {
            return Err(prelaunch_err(
                "project_not_bound",
                "Project changed before dispatch.",
            ));
        }
        revalidate_live_task_budget(runtime).await?;
    }
    if let Some(existing) = existing {
        match existing.state {
            WorkstreamState::Running => {
                return Err(prelaunch_err(
                    "workstream_running",
                    format!("Workstream '{stream_name}' is already running."),
                ));
            }
            WorkstreamState::PausedError => {
                return Err(prelaunch_err(
                    "workstream_paused_error",
                    format!("Workstream '{stream_name}' is paused due to previous errors."),
                ));
            }
            WorkstreamState::Idle => {
                if existing.persistence != WorkstreamPersistence::Persistent {
                    if existing.last_checkpoint_ref.is_some() || existing.rollout_ref.is_some() {
                        return Err(prelaunch_err(
                            "workstream_invalid_state",
                            format!(
                                "Non-persistent workstream '{stream_name}' cannot be resumed from idle."
                            ),
                        ));
                    }
                    if request.persistence == Some(WorkstreamPersistence::Persistent) {
                        return Err(prelaunch_err(
                            "workstream_persistence_mismatch",
                            format!(
                                "Workstream '{stream_name}' is one_off and cannot be launched as persistent."
                            ),
                        ));
                    }

                    let write_isolation = prepare_write_isolation(
                        runtime,
                        request,
                        Some(existing.write_mode),
                        existing.rollout_ref.as_deref(),
                    )
                    .await?;
                    let effective_model = request
                        .model
                        .clone()
                        .or_else(|| existing.model_override.clone());
                    let mut launching = existing;
                    launching.state = WorkstreamState::Running;
                    apply_launch_overrides_to_record(
                        &mut launching,
                        request,
                        &effective_model,
                        &write_isolation,
                    );
                    launching.updated_at = chrono::Utc::now().to_rfc3339();
                    let persisted = match upsert_workstream(
                        &store.projects_root,
                        &store.project_key,
                        launching,
                    ) {
                        Ok(persisted) => persisted,
                        Err(err) => {
                            discard_isolated_workspace(&write_isolation).await;
                            return Err(prelaunch_err(
                                "workstream_store_error",
                                format!(
                                    "Failed to launch pre-created workstream '{stream_name}': {err}"
                                ),
                            ));
                        }
                    };

                    return Ok(PreparedWorkstreamLaunch {
                        tracked: Some(TrackedWorkstream {
                            memory: WorkstreamMemory::for_parent(runtime),
                            store,
                            name: persisted.name,
                            persistence: WorkstreamPersistence::OneOff,
                            lease: Some(lease),
                        }),
                        checkpoint_resume: None,
                        isolation: persisted.isolation,
                        effective_model,
                        write_isolation,
                    });
                }
                if request.persistence == Some(WorkstreamPersistence::OneOff) {
                    return Err(prelaunch_err(
                        "workstream_persistence_mismatch",
                        format!(
                            "Workstream '{stream_name}' is persistent and cannot be launched as one_off."
                        ),
                    ));
                }

                revalidate_live_task_budget(runtime).await?;
                if existing.has_checkpoint_history() {
                    existing
                        .verify_checkpoint(&store.project_key, runtime.rollouts_dir())
                        .await
                        .map_err(|e| prelaunch_err("checkpoint_unavailable", e.to_string()))?;
                }
                let write_isolation = prepare_write_isolation(
                    runtime,
                    request,
                    Some(existing.write_mode),
                    existing.last_checkpoint_ref.as_deref(),
                )
                .await?;

                let checkpoint_resume =
                    existing
                        .last_checkpoint_ref
                        .as_ref()
                        .map(|ckpt| ResumeTarget {
                            request_id: String::new(),
                            child_pid: None,
                            rollout_path: Some(ckpt.clone()),
                        });
                let effective_model = request
                    .model
                    .clone()
                    .or_else(|| existing.model_override.clone());
                let mut resumed = match resume_workstream(
                    &store.projects_root,
                    &store.project_key,
                    stream_name,
                ) {
                    Ok(resumed) => resumed,
                    Err(err) => {
                        discard_isolated_workspace(&write_isolation).await;
                        return Err(prelaunch_err(
                            "workstream_store_error",
                            format!("Failed to resume workstream '{stream_name}': {err}"),
                        ));
                    }
                };

                if apply_launch_overrides_to_record(
                    &mut resumed,
                    request,
                    &effective_model,
                    &write_isolation,
                ) {
                    resumed = match upsert_workstream(
                        &store.projects_root,
                        &store.project_key,
                        resumed,
                    ) {
                        Ok(resumed) => resumed,
                        Err(err) => {
                            discard_isolated_workspace(&write_isolation).await;
                            return Err(prelaunch_err(
                                "workstream_store_error",
                                format!(
                                    "Failed to update resumed workstream '{stream_name}': {err}"
                                ),
                            ));
                        }
                    };
                }

                return Ok(PreparedWorkstreamLaunch {
                    tracked: Some(TrackedWorkstream {
                        memory: WorkstreamMemory::for_parent(runtime),
                        store,
                        name: resumed.name,
                        persistence: WorkstreamPersistence::Persistent,
                        lease: Some(lease),
                    }),
                    checkpoint_resume,
                    isolation: resumed.isolation,
                    effective_model,
                    write_isolation,
                });
            }
            WorkstreamState::Archived => {
                if existing.persistence == WorkstreamPersistence::Persistent {
                    return Err(prelaunch_err(
                        "workstream_archived",
                        format!(
                            "Archived persistent workstream '{stream_name}' cannot be resumed implicitly."
                        ),
                    ));
                }
                // Reusing an archived one_off stream name starts a fresh record below.
            }
        }
    }

    let persistence = request.effective_persistence();
    if !create_only && persistence == WorkstreamPersistence::Persistent {
        revalidate_live_task_budget(runtime).await?;
    }
    let write_isolation = prepare_write_isolation(runtime, request, None, None).await?;

    let scope = request
        .scope
        .clone()
        .unwrap_or_else(|| format!("{}: {}", request.role, request.task));
    let mut record = WorkstreamRecord::new(stream_name, scope, persistence);
    record.write_mode = write_isolation.write_mode;
    record.worktree_ref = write_isolation
        .isolated_workspace
        .as_ref()
        .map(|ctx| ctx.allocation.workspace_ref.clone());
    let mut checkpoint_resume = None;
    if let LaunchGuard::Fork(Some(link)) = guard {
        if link.tape {
            // Recheck membership after admission, including approval retries.
            let invalid = || prelaunch_err("checkpoint_unavailable", "Tape point unavailable.");
            let source =
                load_workstream_record(&store.projects_root, &store.project_key, &link.stream_name)
                    .ok()
                    .flatten()
                    .ok_or_else(invalid)?;
            let path = link
                .tape_path(runtime.rollouts_dir(), &source)
                .map_err(|_| invalid())?;
            crate::rollout::RolloutRecorder::load_history(&path)
                .await
                .map_err(|_| invalid())?;
            checkpoint_resume = Some(ResumeTarget {
                request_id: String::new(),
                child_pid: None,
                rollout_path: Some(path.to_str().ok_or_else(invalid)?.to_owned()),
            });
        }
        record.display_name = Some(request.role.clone());
        record.forked_from = Some(Box::new(link.clone()));
    }
    record.model_override.clone_from(&request.model);
    record.isolation = request.isolation;

    let persisted = match upsert_workstream(&store.projects_root, &store.project_key, record) {
        Ok(persisted) => persisted,
        Err(err) => {
            discard_isolated_workspace(&write_isolation).await;
            return Err(prelaunch_err(
                "workstream_store_error",
                format!("Failed to persist workstream '{stream_name}': {err}"),
            ));
        }
    };

    Ok(PreparedWorkstreamLaunch {
        tracked: Some(TrackedWorkstream {
            memory: WorkstreamMemory::for_parent(runtime),
            store,
            name: persisted.name,
            persistence,
            lease: Some(lease),
        }),
        checkpoint_resume,
        isolation: request.isolation,
        effective_model: request.model.clone(),
        write_isolation,
    })
}

fn acquire_interactive_stream_lease(
    store: &ProjectWorkstreamStoreRef,
    stream_name: &str,
) -> std::result::Result<Arc<StreamLeaseGuard>, Box<PrelaunchFailure>> {
    match StreamLeaseGuard::try_acquire(
        &store.projects_root,
        &store.project_key,
        stream_name,
        StreamLeaseHolderKind::Interactive,
        None,
    ) {
        Ok(StreamLeaseAcquireResult::Acquired(guard)) => Ok(Arc::new(guard)),
        Ok(StreamLeaseAcquireResult::Contention { holder }) => {
            let holder_desc = holder
                .map(|h| format!("{:?} pid={}", h.holder_kind, h.pid))
                .unwrap_or_else(|| "another active session".to_string());
            Err(prelaunch_err(
                "workstream_locked",
                format!("Workstream '{stream_name}' is currently locked by {holder_desc}."),
            ))
        }
        Err(err) => Err(prelaunch_err(
            "workstream_lease_error",
            format!("Failed to acquire lease lock for workstream '{stream_name}': {err}"),
        )),
    }
}

fn apply_launch_overrides_to_record(
    record: &mut WorkstreamRecord,
    request: &SubagentSpawnRequest,
    effective_model: &Option<String>,
    write_isolation: &PreparedWriteIsolation,
) -> bool {
    let mut updated = false;
    if let Some(scope) = request
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && record.scope != scope
    {
        record.scope = scope.to_string();
        updated = true;
    }
    if &record.model_override != effective_model {
        record.model_override.clone_from(effective_model);
        updated = true;
    }
    if record.isolation < request.isolation {
        record.isolation = request.isolation;
        updated = true;
    }
    if record.write_mode != write_isolation.write_mode {
        record.write_mode = write_isolation.write_mode;
        updated = true;
    }
    let next_worktree_ref = write_isolation
        .isolated_workspace
        .as_ref()
        .map(|ctx| ctx.allocation.workspace_ref.clone());
    if next_worktree_ref.is_some() && record.worktree_ref != next_worktree_ref {
        record.worktree_ref = next_worktree_ref;
        updated = true;
    }
    updated
}

async fn prepare_write_isolation(
    runtime: &DelegatedSkillRuntime<'_>,
    request: &SubagentSpawnRequest,
    default_write_mode: Option<WorkstreamWriteMode>,
    rollout_ref: Option<&str>,
) -> std::result::Result<PreparedWriteIsolation, Box<PrelaunchFailure>> {
    let queue = runtime.write_isolation_queue().clone();
    let rw_resources = resolve_write_resources(&request.host_mounts, runtime.workspace_isolation());
    let requested_write_mode = request.write_mode.or(default_write_mode);
    let can_escalate = request.long_running && runtime.workspace_isolation().is_some();
    let write_mode = resolve_effective_write_mode_with_resources(
        request.read_only,
        requested_write_mode,
        can_escalate,
        &request.host_mounts,
        &rw_resources,
        &queue,
    )
    .map_err(|msg| prelaunch_err("write_mode_conflict", msg))?;
    let escalated_from_contention =
        requested_write_mode.is_none() && write_mode == WorkstreamWriteMode::Worktree;

    match write_mode {
        WorkstreamWriteMode::ReadOnly => Ok(PreparedWriteIsolation {
            write_mode,
            queue,
            shared_write_resources: Vec::new(),
            isolated_workspace: None,
        }),
        WorkstreamWriteMode::SharedQueue => Ok(PreparedWriteIsolation {
            write_mode,
            queue,
            shared_write_resources: rw_resources,
            isolated_workspace: None,
        }),
        WorkstreamWriteMode::Worktree => {
            let Some(port) = runtime.workspace_isolation().cloned() else {
                return Err(prelaunch_err(
                    "workspace_isolation_unavailable",
                    "Requested `worktree` / `cow_workspace` write isolation, but no WorkspaceIsolationPort is configured.",
                ));
            };
            let rw_mounts: Vec<_> = request
                .host_mounts
                .iter()
                .filter(|m| m.access == SpawnMountAccess::ReadWrite)
                .collect();
            let primary_rw = match rw_mounts.as_slice() {
                [only] => *only,
                [] => {
                    return Err(prelaunch_err(
                        "write_mode_conflict",
                        "Worktree write isolation requires a read_write host_mount.",
                    ));
                }
                _ => {
                    return Err(prelaunch_err(
                        "write_mode_conflict",
                        "Worktree write isolation supports only one read_write host_mount; use shared_queue for multiple writable mounts.",
                    ));
                }
            };
            let workstream_name = request
                .stream_name
                .clone()
                .unwrap_or_else(|| request.role.clone());
            let why = request
                .scope
                .clone()
                .unwrap_or_else(|| request.task.clone());
            let source_mode = if escalated_from_contention {
                IsolatedSourceMode::CleanGitBase {
                    expected_rev: None,
                    require_clean_host_tree: false,
                }
            } else {
                IsolatedSourceMode::WorkingTreeSnapshot
            };
            let allocation = match port
                .allocate_workspace(IsolatedWorkspaceRequest {
                    workstream_name: workstream_name.clone(),
                    source_grant_id: primary_rw.grant.clone(),
                    source_namespace_path: primary_rw.target.clone(),
                    rollout_ref: rollout_ref.map(str::to_string),
                    why: why.clone(),
                    source_mode,
                    allow_commit: true,
                })
                .await
            {
                Ok(alloc) => alloc,
                Err(err) if escalated_from_contention => {
                    warn!(
                        %err,
                        "Contention-escalated clean Git worktree unavailable; serializing on shared_queue"
                    );
                    return Ok(PreparedWriteIsolation {
                        write_mode: WorkstreamWriteMode::SharedQueue,
                        queue,
                        shared_write_resources: rw_resources,
                        isolated_workspace: None,
                    });
                }
                Err(err) => {
                    return Err(prelaunch_err(
                        "workspace_isolation_failed",
                        format!("Failed to allocate isolated workspace: {err:#}"),
                    ));
                }
            };
            Ok(PreparedWriteIsolation {
                write_mode,
                queue,
                shared_write_resources: Vec::new(),
                isolated_workspace: Some(IsolatedWorkspaceContext {
                    port,
                    allocation,
                    workstream_name,
                    why,
                    replaced_mount_target: primary_rw.target.clone(),
                }),
            })
        }
    }
}

/// Best-effort cleanup of an allocated isolated workspace when launch aborts before execution.
pub(in crate::runtime) async fn discard_isolated_workspace(
    write_isolation: &PreparedWriteIsolation,
) {
    if let Some(ctx) = write_isolation.isolated_workspace.as_ref()
        && let Err(error) = ctx
            .port
            .discard_workspace(&ctx.allocation.workspace_ref)
            .await
    {
        warn!(
            workspace_ref = %ctx.allocation.workspace_ref,
            %error,
            "Failed to discard isolated workspace after aborted subagent launch"
        );
    }
}

/// Apply narrowed isolated workspace mount and cwd onto a resolved `SpawnSpec`.
pub(in crate::runtime) fn apply_isolated_workspace_to_spawn_spec(
    spec: &mut alan_agent_protocol::SpawnSpec,
    ctx: &IsolatedWorkspaceContext,
) {
    let mut replaced = false;
    for mount in &mut spec.host_mounts {
        if mount.access == SpawnMountAccess::ReadWrite && mount.target == ctx.replaced_mount_target
        {
            *mount = ctx.allocation.narrowed_grant.clone();
            replaced = true;
            break;
        }
    }
    if !replaced {
        spec.host_mounts.push(ctx.allocation.narrowed_grant.clone());
    }
    if let Some(cwd) = spec.launch.cwd.as_ref()
        && cwd.starts_with(&ctx.replaced_mount_target)
    {
        spec.launch.cwd = Some(ctx.allocation.narrowed_grant.target.clone());
    }
}

/// Transition a tracked workstream to its terminal/idle state after child execution completes.
pub(in crate::runtime) async fn finalize_tracked_workstream(
    tracked: Option<&TrackedWorkstream>,
    rollouts_dir: Option<&Path>,
    result: &ChildRuntimeResult,
    output_reference: Option<&DelegatedSkillOutputRef>,
) -> Option<WorkstreamRecord> {
    let tracked = tracked?;
    let discovered_rollout = match result.rollout_path.clone() {
        Some(path) => Some(path),
        None => match result
            .pause
            .as_ref()
            .and_then(|pause| pause.inherited.as_ref())
            .map(|inherited| PathBuf::from(&inherited.rollout_path))
        {
            Some(path) => Some(path),
            None => resolve_child_rollout(rollouts_dir, result).await,
        },
    };
    let checkpoint_ref = discovered_rollout
        .as_ref()
        .map(|path| path.display().to_string());
    let rollout_ref = checkpoint_ref
        .clone()
        .or_else(|| output_reference.map(|reference| reference.path.clone()));

    let has_checkpoint = checkpoint_ref.is_some();
    let has_rollout = rollout_ref.is_some();
    let state = match (tracked.persistence, &result.status) {
        (WorkstreamPersistence::OneOff, _) => WorkstreamState::Archived,
        (_, ChildRuntimeStatus::Completed | ChildRuntimeStatus::Cancelled) => WorkstreamState::Idle,
        (_, ChildRuntimeStatus::Paused)
            if result
                .pause
                .as_ref()
                .is_some_and(|pause| pause.inherited.is_some()) =>
        {
            WorkstreamState::Idle
        }
        _ => WorkstreamState::PausedError,
    };
    let store = &tracked.store;
    let outcome = async {
        let mut record =
            load_workstream_record(&store.projects_root, &store.project_key, &tracked.name)?
                .ok_or_else(|| anyhow::anyhow!("missing tracked workstream"))?;
        anyhow::ensure!(
            record.persistence == tracked.persistence && record.state == WorkstreamState::Running,
            "workstream changed while running"
        );
        if result.status == ChildRuntimeStatus::Completed
            && record.write_mode == WorkstreamWriteMode::ReadOnly
            && record.worktree_ref.is_none()
        {
            record
                .record_closed_checkpoint(
                    &store.project_key,
                    rollouts_dir,
                    checkpoint_ref.as_deref(),
                )
                .await;
        } else {
            record
                .record_checkpoint(&store.project_key, rollouts_dir, checkpoint_ref.as_deref())
                .await;
        }
        if has_checkpoint {
            record.last_checkpoint_ref = checkpoint_ref;
        }
        if has_rollout {
            record.rollout_ref = rollout_ref;
        }
        record.state = state;
        record.updated_at = chrono::Utc::now().to_rfc3339();
        upsert_workstream(&store.projects_root, &store.project_key, record)
    }
    .await;

    match outcome {
        Ok(mut record) => {
            // The Ledger retains a previous checkpoint for explicit recovery.
            // Callers use this return value as evidence for the current attempt.
            if !has_checkpoint {
                record.last_checkpoint_ref = None;
            }
            if !has_rollout {
                record.rollout_ref = None;
            }
            Some(record)
        }
        Err(error) => {
            warn!(
                stream = %tracked.name,
                project = %tracked.store.project_key,
                %error,
                "Failed to update workstream record after child completion"
            );
            None
        }
    }
}

/// Different boots reuse /proc/N. Resolve only the recorder named by this
/// run's terminal result. Neither mtime nor PID establishes ownership.
pub(in crate::runtime) async fn resolve_child_rollout(
    rollouts_dir: Option<&Path>,
    result: &ChildRuntimeResult,
) -> Option<PathBuf> {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    let run = result.child_run.as_ref()?;
    if result.child_run_id.as_ref()? != &run.id
        || result.process_path.is_empty()
        || result.process_path != run.child_process_path
    {
        return None;
    }
    let id = run.rollout_id?.to_string();
    let suffix = format!("-{id}.jsonl");
    let mut entries = tokio::fs::read_dir(rollouts_dir?).await.ok()?;
    let mut matched = None;
    while let Some(entry) = entries.next_entry().await.ok()? {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|s| s.starts_with("rollout-") && s.ends_with(&suffix))
        {
            if matched.is_some() || !entry.file_type().await.ok()?.is_file() {
                return None;
            }
            matched = Some(entry.path());
        }
    }
    let path = matched?;
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options.open(&path).await.ok()?;
    if !file.metadata().await.ok()?.is_file() {
        return None;
    }
    let mut line = Vec::new();
    BufReader::new(file)
        .take(64 * 1024)
        .read_until(b'\n', &mut line)
        .await
        .ok()?;
    let RolloutItem::AgentMachineMeta(meta) = serde_json::from_slice(&line).ok()? else {
        return None;
    };
    (meta.process_path == run.child_process_path && meta.rollout_id == id).then_some(path)
}

#[cfg(test)]
#[path = "workstream_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "rollout_identity_tests.rs"]
mod rollout_identity_tests;
