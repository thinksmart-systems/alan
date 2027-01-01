//! Ad-hoc `spawn_subagent` virtual tool and shared child-batch helpers.

mod batch;
mod commit;
mod evidence_refs;
#[cfg(test)]
mod multiagent_contract_tests;
mod workstream;
#[cfg(test)]
mod write_isolation_integration_tests;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use alan_agent_protocol::{
    Event, SpawnGoalRef, SpawnHandle, SpawnHostMount, SpawnLaunchInputs, SpawnMountAccess,
    SpawnRuntimeOverrides, SpawnSpec, SpawnTarget,
};
use anyhow::Result;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::agent_machine::NormalizedToolCall;
use crate::agent_machine::pending_resume::ResumeTarget;
use crate::llm::ToolDefinition;

use super::async_workstreams::AsyncChildLaunchFn;
use super::async_workstreams::default_async_child_launch_fn;
use super::child_agents::{ChildLaunchRuntime, spawn_child_runtime_cancellable};
use super::delegated_child_run::ChildRuntimeResult;
use super::delegated_skill_evidence::{
    attach_workstream_action_metadata, build_subagent_action_metadata,
};
use super::delegated_skill_tool::{
    DEFAULT_DELEGATED_TIMEOUT_SECS, DelegatedSkillRuntime, MAX_DELEGATED_HOST_MOUNTS,
    MAX_DELEGATED_PATH_CHARS, MAX_DELEGATED_SKILL_ID_CHARS, MAX_DELEGATED_TASK_CHARS,
    MAX_DELEGATED_TIMEOUT_SECS, parse_host_mounts, parse_optional_path_argument,
    parse_optional_timeout_secs_argument, resolve_delegated_launch_path,
};
use super::project_workstreams::{
    WorkstreamPersistence, WorkstreamWriteMode, validate_project_key,
};
use super::transition::NamespaceAgentFiles;
use super::virtual_tool::VirtualToolOutcome;

#[cfg(test)]
use batch::execute_prepared_slot_with_async;
pub(in crate::runtime) use batch::{
    PrelaunchFailure, PreparedSubagent, SlotExecutionError, commit_executed_slot,
    prepare_subagent_slot,
};
pub(in crate::runtime) use commit::{allocate_running_subagent_action, finalize_action_record};
pub(in crate::runtime) use workstream::{
    TrackedWorkstream, finalize_tracked_workstream, resolve_child_rollout,
};

pub(super) const MAX_SUBAGENT_ROLE_CHARS: usize = 120;
pub(super) const MAX_SUBAGENT_MODEL_CHARS: usize = 120;
pub(super) const MAX_WORKSTREAM_NAME_CHARS: usize = 128;
pub(super) const MAX_WORKSTREAM_SCOPE_CHARS: usize = 512;
pub(super) const MAX_EVIDENCE_REFS: usize = 4;
pub(super) const MAX_EVIDENCE_REF_CHARS: usize = 256;

/// Spawn closure signature shared between `spawn_subagent`, `invoke_delegated_skill`,
/// and background workstream execution.
pub(in crate::runtime) type SubagentSpawnFn = Arc<
    dyn Fn(
            ChildLaunchRuntime,
            SpawnSpec,
            CancellationToken,
            Option<ResumeTarget>,
            Option<ActionProgressTracker>,
        ) -> Pin<Box<dyn Future<Output = Result<ChildRuntimeResult>> + Send>>
        + Send
        + Sync,
>;

/// Tracks a live `actions/<id>` entry while its child Process starts and runs.
#[derive(Clone)]
pub(in crate::runtime) struct ActionProgressTracker {
    agent_files: NamespaceAgentFiles,
    action_id: String,
    label: String,
    stream_name: Option<String>,
    persistence: Option<WorkstreamPersistence>,
    background: bool,
}

impl ActionProgressTracker {
    pub(in crate::runtime) fn new(
        agent_files: NamespaceAgentFiles,
        action_id: String,
        label: String,
    ) -> Self {
        Self {
            agent_files,
            action_id,
            label,
            stream_name: None,
            persistence: None,
            background: false,
        }
    }

    pub(in crate::runtime) fn with_workstream_metadata(
        mut self,
        stream_name: Option<String>,
        persistence: Option<WorkstreamPersistence>,
        background: bool,
    ) -> Self {
        self.stream_name = stream_name;
        self.persistence = persistence;
        self.background = background;
        self
    }

    pub(in crate::runtime) async fn mark_started(
        &self,
        child_pid: &str,
        child_run_id: &str,
        process_path: &str,
    ) {
        let mut doc = build_subagent_action_metadata(
            &self.label,
            Some(child_pid),
            Some(child_run_id),
            "running",
            Some(process_path),
            None,
        );
        attach_workstream_action_metadata(
            &mut doc,
            self.stream_name.as_deref(),
            self.persistence,
            self.background,
        );
        let _ = self
            .agent_files
            .update_running_action(&self.action_id, &doc.to_string(), Some(process_path))
            .await;
    }
}

/// Parsed arguments for an ad-hoc `spawn_subagent` virtual tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::runtime) struct SubagentSpawnRequest {
    pub(in crate::runtime) coordinator: bool,
    pub(in crate::runtime) role: String,
    pub(in crate::runtime) task: String,
    pub(in crate::runtime) model: Option<String>,
    pub(in crate::runtime) read_only: bool,
    pub(in crate::runtime) cwd: Option<PathBuf>,
    pub(in crate::runtime) isolation: Option<alan_agent_protocol::ExecutionIsolation>,
    pub(in crate::runtime) allowed_mounts: Vec<String>,
    pub(in crate::runtime) host_mounts: Vec<SpawnHostMount>,
    pub(in crate::runtime) timeout_secs: Option<u64>,
    pub(in crate::runtime) stream_name: Option<String>,
    pub(in crate::runtime) persistence: Option<WorkstreamPersistence>,
    pub(in crate::runtime) scope: Option<String>,
    pub(in crate::runtime) background: bool,
    pub(in crate::runtime) write_mode: Option<WorkstreamWriteMode>,
    pub(in crate::runtime) long_running: bool,
    pub(in crate::runtime) read_memory: bool,
    pub(in crate::runtime) evidence_refs: Vec<String>,
    pub(in crate::runtime) goal_ref: Option<SpawnGoalRef>,
}

impl SubagentSpawnRequest {
    pub(in crate::runtime) fn effective_persistence(&self) -> WorkstreamPersistence {
        self.persistence.unwrap_or(WorkstreamPersistence::OneOff)
    }
}

/// Build the `ToolDefinition` for `spawn_subagent` exposed on Root Agent.
pub(super) fn spawn_subagent_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: "spawn_subagent".to_string(),
        description: "Default to single-agent execution when you can answer directly. For project work match the authorized owner, goal and revision first. Resume a matching named Workstream, keep independent goals separate, and ask when the target or access is unclear. Keep one writer for coupled edits. Only use isolated worktrees with a known base, disjoint authorized paths and cleanup ownership. Use a named background coordinator for independent read-only verifier checks, with goal_ref and evidence_refs. Reconcile the original evidence and revision before reporting. Bring unresolved decisions back to Root."
            .to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "coordinator": {
                    "type": "boolean",
                    "description": "Opt in only for a named project Workstream with background=true. Its Agent may delegate up to four foreground read-only checks within its own budget."
                },
                "role": {
                    "type": "string",
                    "description": "Concise single-line role name for the subagent (for example researcher, reviewer, verifier).",
                    "minLength": 1,
                    "maxLength": MAX_SUBAGENT_ROLE_CHARS
                },
                "task": {
                    "type": "string",
                    "description": "A concise bounded task for the ad-hoc subagent Process.",
                    "minLength": 1,
                    "maxLength": MAX_DELEGATED_TASK_CHARS
                },
                "model": {
                    "type": "string",
                    "description": "Optional effective model override for this subagent.",
                    "minLength": 1,
                    "maxLength": MAX_SUBAGENT_MODEL_CHARS
                },
                "read_only": {
                    "type": "boolean",
                    "description": "When true, restricts the child Process to read-only mounts and read-only tools."
                },
                "cwd": {
                    "type": "string",
                    "description": "Optional normalized alan9 namespace cwd for the subagent. Defaults to parent cwd if mounted or '/' otherwise.",
                    "maxLength": MAX_DELEGATED_PATH_CHARS
                },
                "isolation": {
                    "type": "string",
                    "enum": ["sandbox", "oci", "microvm"],
                    "description": "Minimum command isolation. Use oci for shared-kernel offline Linux checks. Use microvm for untrusted builds. Children and resumed Workstreams cannot lower it. Guest bash requires explicit inputs."
                },
                "allowed_mounts": {
                    "type": "array",
                    "description": "Exact optional service mounts already held by the parent, such as /mnt/github. Omit for none. Project directories require host_mounts.",
                    "maxItems": 16,
                    "uniqueItems": true,
                    "items": {"type": "string", "maxLength": 137}
                },
                "host_mounts": {
                    "type": "array",
                    "description": "Explicit parent-held Host Mount grants for the child (equal-or-narrower than parent posture; read_write rejected when read_only=true). Parent project mounts are NOT implicitly inherited: pass them here whenever the child needs project files or a project cwd.",
                    "maxItems": MAX_DELEGATED_HOST_MOUNTS,
                    "items": {
                        "type": "object",
                        "properties": {
                            "grant": {"type": "string", "minLength": 1, "maxLength": MAX_DELEGATED_SKILL_ID_CHARS},
                            "target": {"type": "string", "minLength": 1, "maxLength": MAX_DELEGATED_PATH_CHARS},
                            "access": {"type": "string", "enum": ["read_only", "read_write"]}
                        },
                        "required": ["grant", "target", "access"],
                        "additionalProperties": false
                    }
                },
                "timeout_secs": {
                    "type": "integer",
                    "description": "Optional bounded timeout in seconds for the subagent run.",
                    "minimum": 1,
                    "maximum": MAX_DELEGATED_TIMEOUT_SECS
                },
                "stream_name": {
                    "type": "string",
                    "description": "Optional named workstream slug for tracking or resuming a project workstream (ASCII alphanumeric, '-', or '_', starting with alphanumeric).",
                    "minLength": 1,
                    "maxLength": MAX_WORKSTREAM_NAME_CHARS
                },
                "persistence": {
                    "type": "string",
                    "enum": ["persistent", "one_off"],
                    "description": "Optional workstream lifecycle policy: 'persistent' checkpoints to idle for later resumption; 'one_off' (default) automatically collapses to archived on completion."
                },
                "scope": {
                    "type": "string",
                    "description": "Optional concise responsibility summary recorded for the named workstream in the Project Ledger.",
                    "minLength": 1,
                    "maxLength": MAX_WORKSTREAM_SCOPE_CHARS
                },
                "background": {
                    "type": "boolean",
                    "description": "When true, launch this workstream asynchronously on an in-instance background task backed by a child Agent Process and return immediately with its running handle (/proc/<pid>, /agent/<pid>, stream_name) so you can fan out independent workstreams concurrently or stay interactive while they run. background=false (default) runs serially and blocks the current turn until each child finishes; use background=true for concurrent multi-subagent fan-out or long-running work. Never poll a background child with `bash sleep`; inspect /agent/root/actions/<action_id>/result or /mnt/work/catalog instead."
                },
                "write_mode": {
                    "type": "string",
                    "enum": ["read_only", "shared_queue", "worktree", "cow_workspace"],
                    "description": "Tiered Host Mount write isolation: 'read_only' runs concurrently; 'shared_queue' (default for routine writes) serializes per grant in FIFO order; 'worktree' / 'cow_workspace' isolates into a narrowed CoW/worktree workspace with merge handoff."
                },
                "long_running": {
                    "type": "boolean",
                    "description": "When true and the target grant already has an active shared_queue writer, automatically isolate into a CoW/worktree workspace."
                },
                "read_memory": {
                    "type": "boolean",
                    "description": "When true, grant read-only access to project memory, including /memory/project-memory.md when present. A named workstream may return memory_proposals in its final JSON (kind and summary) for Root to commit without granting the child write access."
                },
                "evidence_refs": {
                    "type": "array",
                    "description": "Up to 4 parent-owned references to retained action output. Prefer child_run_id or action_id to a reusable stream_name. Also accepts rollout_ref. Missing output or more than 4000 characters per reference or 12000 combined prevents launch.",
                    "maxItems": MAX_EVIDENCE_REFS,
                    "uniqueItems": true,
                    "items": {"type": "string", "minLength": 1, "maxLength": MAX_EVIDENCE_REF_CHARS}
                },
                "goal_ref": {
                    "type": "object",
                    "description": "Optional read-only reference to an owner-authored project goal matching a mounted grant; projects the pinned objective without exposing assertion rules or granting authority.",
                    "properties": {
                        "id": {"type": "string", "minLength": 1, "maxLength": 64},
                        "revision": {"type": "integer", "minimum": 1}
                    },
                    "required": ["id", "revision"],
                    "additionalProperties": false
                }
            },
            "required": ["role", "task"]
        }),
    }
}

pub(in crate::runtime) fn default_subagent_spawn_fn() -> SubagentSpawnFn {
    Arc::new(|runtime, spec, cancel, resume, tracker| {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(ChildRuntimeResult::cancelled_before_launch());
            }
            let controller =
                spawn_child_runtime_cancellable(runtime, spec, &cancel, resume.as_ref()).await?;
            if let Some(tracker) = tracker {
                let pid = controller.process_pid().to_string();
                let run_id = controller.child_run_id().to_string();
                let process_path = format!("/proc/{pid}");
                tracker.mark_started(&pid, &run_id, &process_path).await;
            }
            controller.join_until_cancelled(&cancel).await
        })
    })
}

const WORKER_FIELDS: &[&str] = &[
    "role",
    "task",
    "read_only",
    "host_mounts",
    "cwd",
    "timeout_secs",
    "evidence_refs",
];

pub(super) fn worker_tool_definition() -> ToolDefinition {
    let mut tool = spawn_subagent_tool_definition();
    tool.description = "Delegate one foreground read-only check. Use at most four Workers per Workstream execution. Pass explicit read-only mounts or evidence_refs from earlier Workers. Use only completed evidence from this execution. Verify the original objective and revision before reporting a result or escalating a blocker.".into();
    if let Some(properties) = tool.parameters["properties"].as_object_mut() {
        properties.retain(|key, _| WORKER_FIELDS.contains(&key.as_str()));
    }
    tool.parameters["properties"]["read_only"] = json!({"type": "boolean", "enum": [true]});
    tool.parameters["properties"]["host_mounts"]["items"]["properties"]["access"]["enum"] =
        json!(["read_only"]);
    tool.parameters["required"] = json!(["role", "task", "read_only"]);
    tool
}

fn worker_request(arguments: &Value) -> bool {
    arguments["read_only"] == true
        && arguments.as_object().is_some_and(|fields| {
            fields
                .keys()
                .all(|key| WORKER_FIELDS.contains(&key.as_str()))
        })
}

pub(in crate::runtime) fn parse_subagent_spawn_request(
    arguments: &Value,
) -> Option<SubagentSpawnRequest> {
    let role = arguments.get("role")?.as_str()?.trim().to_string();
    let task = arguments.get("task")?.as_str()?.trim().to_string();
    if role.is_empty()
        || role.chars().count() > MAX_SUBAGENT_ROLE_CHARS
        || role.chars().any(char::is_control)
        || task.is_empty()
        || task.chars().count() > MAX_DELEGATED_TASK_CHARS
    {
        return None;
    }
    let model = match arguments.get("model") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let trimmed = value.as_str()?.trim();
            if trimmed.is_empty()
                || trimmed.chars().count() > MAX_SUBAGENT_MODEL_CHARS
                || trimmed.chars().any(char::is_control)
            {
                return None;
            }
            Some(trimmed.to_string())
        }
    };
    let read_only = match arguments.get("read_only") {
        None | Some(Value::Null) => false,
        Some(value) => value.as_bool()?,
    };
    let cwd = parse_optional_path_argument(arguments, "cwd")?;
    let host_mounts = parse_host_mounts(arguments)?;
    let allowed_mounts = match arguments.get("allowed_mounts") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(paths)) if paths.len() <= 16 => paths
            .iter()
            .map(|v| Some(v.as_str()?.to_owned()))
            .collect::<Option<Vec<_>>>()?,
        _ => return None,
    };
    let timeout_secs = parse_optional_timeout_secs_argument(arguments, "timeout_secs")?;
    let stream_name = match arguments.get("stream_name") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let trimmed = value.as_str()?.trim();
            if trimmed.is_empty()
                || trimmed.chars().count() > MAX_WORKSTREAM_NAME_CHARS
                || validate_project_key(trimmed).is_err()
            {
                return None;
            }
            Some(trimmed.to_string())
        }
    };
    let persistence = match arguments.get("persistence") {
        None | Some(Value::Null) => None,
        Some(value) => match value.as_str()?.trim() {
            "persistent" => Some(WorkstreamPersistence::Persistent),
            "one_off" => Some(WorkstreamPersistence::OneOff),
            _ => return None,
        },
    };
    let scope = match arguments.get("scope") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let trimmed = value.as_str()?.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.chars().count() > MAX_WORKSTREAM_SCOPE_CHARS
                || trimmed.chars().any(char::is_control)
            {
                return None;
            } else {
                Some(trimmed.to_string())
            }
        }
    };
    let background = match arguments.get("background") {
        None | Some(Value::Null) => false,
        Some(value) => value.as_bool()?,
    };
    let coordinator = match arguments.get("coordinator") {
        None | Some(Value::Null) => false,
        Some(value) => value.as_bool()?,
    };
    if coordinator && (!background || stream_name.is_none() || arguments.get("fork_from").is_some())
    {
        return None;
    }
    let write_mode = match arguments.get("write_mode") {
        None | Some(Value::Null) => None,
        Some(value) => match value.as_str()?.trim() {
            "read_only" => Some(WorkstreamWriteMode::ReadOnly),
            "shared_queue" => Some(WorkstreamWriteMode::SharedQueue),
            "worktree" | "cow_workspace" => Some(WorkstreamWriteMode::Worktree),
            _ => return None,
        },
    };
    let long_running = match arguments.get("long_running") {
        None | Some(Value::Null) => false,
        Some(value) => value.as_bool()?,
    };
    let read_memory = match arguments.get("read_memory") {
        None | Some(Value::Null) => false,
        Some(value) => value.as_bool()?,
    };
    let evidence_refs = parse_evidence_refs(arguments)?;
    let goal_ref = parse_goal_ref(arguments)?;
    Some(SubagentSpawnRequest {
        coordinator,
        role,
        task,
        model,
        read_only,
        cwd,
        isolation: arguments
            .get("isolation")
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .ok()?,
        allowed_mounts,
        host_mounts,
        timeout_secs,
        stream_name,
        persistence,
        scope,
        background,
        write_mode,
        long_running,
        read_memory,
        evidence_refs,
        goal_ref,
    })
}

fn parse_evidence_refs(arguments: &Value) -> Option<Vec<String>> {
    let Some(value) = arguments.get("evidence_refs") else {
        return Some(Vec::new());
    };
    if value.is_null() {
        return Some(Vec::new());
    }
    let items = value.as_array()?;
    if items.len() > MAX_EVIDENCE_REFS {
        return None;
    }
    let mut parsed = Vec::with_capacity(items.len());
    for item in items {
        let trimmed = item.as_str()?.trim();
        if trimmed.is_empty()
            || trimmed.chars().count() > MAX_EVIDENCE_REF_CHARS
            || trimmed.chars().any(char::is_control)
            || trimmed.contains("..")
            || parsed.iter().any(|existing| existing == trimmed)
        {
            return None;
        }
        parsed.push(trimmed.to_string());
    }
    Some(parsed)
}

fn parse_goal_ref(arguments: &Value) -> Option<Option<SpawnGoalRef>> {
    let Some(value) = arguments.get("goal_ref") else {
        return Some(None);
    };
    if value.is_null() {
        return Some(None);
    }
    let goal_ref: SpawnGoalRef = serde_json::from_value(value.clone()).ok()?;
    let trimmed = goal_ref.id.trim();
    if goal_ref.revision == 0
        || trimmed.is_empty()
        || trimmed != goal_ref.id
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return None;
    }
    Some(Some(goal_ref))
}

pub(in crate::runtime) fn resolve_subagent_spawn_spec(
    parent_cwd: &Path,
    request: &SubagentSpawnRequest,
) -> std::result::Result<SpawnSpec, Box<PrelaunchFailure>> {
    if request.read_only
        && request
            .host_mounts
            .iter()
            .any(|mount| mount.access == SpawnMountAccess::ReadWrite)
    {
        return Err(Box::new(PrelaunchFailure {
            status: "read_only_mount_conflict".to_string(),
            error_kind: "read_only_mount_conflict".to_string(),
            message: "Read-only subagent cannot request read_write host_mounts.".to_string(),
            delegated_result: None,
        }));
    }

    let default_cwd = if request
        .host_mounts
        .iter()
        .any(|mount| parent_cwd.starts_with(&mount.target))
    {
        parent_cwd.to_path_buf()
    } else if let Some(first_mount) = request.host_mounts.first() {
        first_mount.target.clone()
    } else {
        PathBuf::from("/")
    };
    let requested_cwd = request.cwd.as_deref().unwrap_or(&default_cwd);
    let cwd = match resolve_delegated_launch_path(requested_cwd, Some(parent_cwd), "cwd") {
        Ok(path) => path,
        Err(delegated_err) => {
            return Err(Box::new(PrelaunchFailure {
                status: "invalid_request".to_string(),
                error_kind: delegated_err
                    .error_kind
                    .clone()
                    .unwrap_or_else(|| "invalid_cwd".to_string()),
                message: delegated_err.summary.clone(),
                delegated_result: Some(*delegated_err),
            }));
        }
    };

    let spec = SpawnSpec {
        target: SpawnTarget::AdHocSubagent {
            role: request.role.clone(),
        },
        launch: SpawnLaunchInputs {
            task: request.task.clone(),
            cwd: Some(cwd),
            timeout_secs: Some(
                request
                    .timeout_secs
                    .unwrap_or(DEFAULT_DELEGATED_TIMEOUT_SECS),
            ),
            output_dir: None,
            evidence_refs: request.evidence_refs.clone(),
            goal_ref: request.goal_ref.clone(),
        },
        handles: if request.read_memory {
            vec![SpawnHandle::ApprovalScope, SpawnHandle::Memory]
        } else {
            vec![SpawnHandle::ApprovalScope]
        },
        host_mounts: request.host_mounts.clone(),
        runtime_overrides: SpawnRuntimeOverrides {
            model: request.model.clone(),
            isolation: request.isolation,
            allowed_mounts: request.allowed_mounts.clone(),
            read_only: request.read_only,
            ..SpawnRuntimeOverrides::default()
        },
        delegated: None,
    };
    if let Err(err) = spec.validate_agent_process_launch() {
        return Err(Box::new(PrelaunchFailure {
            status: "invalid_request".to_string(),
            error_kind: "invalid_spawn_spec".to_string(),
            message: err.to_string(),
            delegated_result: None,
        }));
    }
    Ok(spec)
}

/// Handle one sequential `spawn_subagent` call through the shared prepare/execute/commit path.
pub(super) async fn handle_spawn_subagent<E, F>(
    runtime: DelegatedSkillRuntime<'_>,
    subagent_spawn_enabled: bool,
    tool_call: &NormalizedToolCall,
    tool_arguments: &Value,
    cancel: &CancellationToken,
    task_cancel: &CancellationToken,
    emit: &mut E,
) -> Result<VirtualToolOutcome>
where
    E: FnMut(Event) -> F,
    F: Future<Output = ()>,
{
    handle_spawn_subagent_with_spawn(
        runtime,
        subagent_spawn_enabled,
        tool_call,
        tool_arguments,
        cancel,
        task_cancel,
        emit,
        default_subagent_spawn_fn(),
    )
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "Subagent dispatch takes explicit runtime, feature gate, call arguments, cancellation tokens, emitter, and spawn hook"
)]
pub(in crate::runtime) async fn handle_spawn_subagent_with_spawn<E, F>(
    runtime: DelegatedSkillRuntime<'_>,
    subagent_spawn_enabled: bool,
    tool_call: &NormalizedToolCall,
    tool_arguments: &Value,
    cancel: &CancellationToken,
    task_cancel: &CancellationToken,
    emit: &mut E,
    spawn_fn: SubagentSpawnFn,
) -> Result<VirtualToolOutcome>
where
    E: FnMut(Event) -> F,
    F: Future<Output = ()>,
{
    dispatch_subagent(
        runtime,
        subagent_spawn_enabled,
        tool_call,
        tool_arguments,
        cancel,
        task_cancel,
        emit,
        spawn_fn,
        default_async_child_launch_fn(),
    )
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "One dispatch path for foreground and background launchers"
)]
async fn dispatch_subagent<E, F>(
    mut runtime: DelegatedSkillRuntime<'_>,
    subagent_spawn_enabled: bool,
    tool_call: &NormalizedToolCall,
    tool_arguments: &Value,
    cancel: &CancellationToken,
    task_cancel: &CancellationToken,
    emit: &mut E,
    spawn_fn: SubagentSpawnFn,
    async_launch_fn: AsyncChildLaunchFn,
) -> Result<VirtualToolOutcome>
where
    E: FnMut(Event) -> F,
    F: Future<Output = ()>,
{
    emit(Event::ToolCallStarted {
        title: None,
        id: tool_call.id.clone(),
        name: tool_call.name.clone(),
        audit: None,
    })
    .await;

    let slot = prepare_subagent_slot(
        &mut runtime,
        subagent_spawn_enabled,
        tool_call,
        tool_arguments,
    )
    .await?;

    let child_cancel = CancellationToken::new();
    let cancel_parent = cancel.clone();
    let cancel_task = task_cancel.clone();
    let cancel_forward = child_cancel.clone();
    let watcher = tokio::spawn(async move {
        tokio::select! {
            _ = cancel_parent.cancelled() => cancel_forward.cancel(),
            _ = cancel_task.cancelled() => cancel_forward.cancel(),
            _ = cancel_forward.cancelled() => {}
        }
    });

    let executed = batch::execute_prepared_slot_with_async(
        slot,
        runtime.agent_files.clone(),
        runtime.async_workstreams().clone(),
        runtime.rollouts_dir().map(Path::to_path_buf),
        runtime.child_run_registry().clone(),
        child_cancel.clone(),
        spawn_fn,
        async_launch_fn,
    )
    .await;
    child_cancel.cancel();
    let _ = watcher.await;

    commit_executed_slot(&mut runtime, executed, cancel, task_cancel, emit).await
}

#[cfg(test)]
#[allow(
    clippy::too_many_arguments,
    reason = "Test helper injects custom async child launcher alongside runtime, call arguments, cancellation tokens, and emitter"
)]
pub(in crate::runtime) async fn handle_spawn_subagent_with_async_launch<E, F>(
    runtime: DelegatedSkillRuntime<'_>,
    subagent_spawn_enabled: bool,
    tool_call: &NormalizedToolCall,
    tool_arguments: &Value,
    cancel: &CancellationToken,
    task_cancel: &CancellationToken,
    emit: &mut E,
    async_launch_fn: AsyncChildLaunchFn,
) -> Result<VirtualToolOutcome>
where
    E: FnMut(Event) -> F,
    F: Future<Output = ()>,
{
    dispatch_subagent(
        runtime,
        subagent_spawn_enabled,
        tool_call,
        tool_arguments,
        cancel,
        task_cancel,
        emit,
        default_subagent_spawn_fn(),
        async_launch_fn,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordination_is_explicit_and_worker_fields_are_narrower_than_root() {
        let mut root = json!({"role":"coordinator","task":"Check release","read_only":false});
        assert!(!parse_subagent_spawn_request(&root).unwrap().coordinator);
        root["coordinator"] = json!(true);
        assert!(parse_subagent_spawn_request(&root).is_none());
        root["background"] = json!(true);
        assert!(parse_subagent_spawn_request(&root).is_none());
        root["stream_name"] = json!("release");
        let request = parse_subagent_spawn_request(&root).unwrap();
        assert!(request.coordinator);
        assert_eq!(commit::subagent_arguments_json(&request), root);
        let worker = json!({"role":"reviewer","task":"Check evidence","read_only":true,
            "evidence_refs":["/agent/42"]});
        assert!(worker_request(&worker));
        let schema = worker_tool_definition().parameters;
        for field in [
            "stream_name",
            "background",
            "model",
            "coordinator",
            "allowed_mounts",
            "goal_ref",
            "read_memory",
            "write_mode",
        ] {
            assert!(schema["properties"].get(field).is_none());
            let mut invalid = worker.clone();
            invalid[field] = json!(true);
            assert!(!worker_request(&invalid), "{field}");
        }
        assert!(!worker_request(
            &json!({"role":"r","task":"x","read_only":false})
        ));
    }

    #[test]
    fn parse_subagent_spawn_request_validates_fields_and_mounts() {
        let req = parse_subagent_spawn_request(&json!({
            "role": "researcher",
            "task": "Trace auth login flow",
            "model": "gpt-5.4",
            "read_only": true,
            "cwd": "/mnt/project",
            "allowed_mounts": ["/mnt/github"],
            "host_mounts": [{"grant": "g1", "target": "/mnt/project", "access": "read_only"}],
            "timeout_secs": 45
        }))
        .unwrap();
        assert_eq!(req.role, "researcher");
        assert!(req.read_only);
        assert_eq!(req.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(req.timeout_secs, Some(45));
        let launch = resolve_subagent_spawn_spec(Path::new("/"), &req).unwrap();
        assert_eq!(launch.runtime_overrides.allowed_mounts, ["/mnt/github"]);
        assert!(
            parse_subagent_spawn_request(
                &json!({"role": "r", "task": "x", "allowed_mounts": ["/mnt/github", 1]})
            )
            .is_none()
        );
        let invalid = parse_subagent_spawn_request(
            &json!({"role": "r", "task": "x", "allowed_mounts": ["/mnt/mcp"]}),
        )
        .unwrap();
        assert!(resolve_subagent_spawn_spec(Path::new("/"), &invalid).is_err());

        assert!(parse_subagent_spawn_request(&json!({"role": "", "task": "x"})).is_none());
        assert!(parse_subagent_spawn_request(&json!({"role": "bad\nrole", "task": "x"})).is_none());
        assert!(
            parse_subagent_spawn_request(&json!({"role": "a", "task": "x", "read_only": "yes"}))
                .is_none()
        );
    }

    #[test]
    fn read_only_subagent_rejects_read_write_host_mounts() {
        let req = SubagentSpawnRequest {
            coordinator: false,
            role: "reviewer".to_string(),
            task: "Inspect".to_string(),
            model: None,
            read_only: true,
            cwd: Some(PathBuf::from("/mnt/project")),
            isolation: None,
            allowed_mounts: Vec::new(),
            host_mounts: vec![SpawnHostMount {
                grant: "grant-1".to_string(),
                target: PathBuf::from("/mnt/project"),
                access: SpawnMountAccess::ReadWrite,
            }],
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
        };
        let err = resolve_subagent_spawn_spec(Path::new("/mnt/project"), &req).unwrap_err();
        assert_eq!(err.error_kind, "read_only_mount_conflict");
    }

    #[test]
    fn subagent_without_mounts_defaults_cwd_to_root() {
        let req = SubagentSpawnRequest {
            coordinator: false,
            role: "planner".to_string(),
            task: "Draft checklist".to_string(),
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
        };
        let spec = resolve_subagent_spawn_spec(Path::new("/mnt/project"), &req).unwrap();
        assert_eq!(spec.launch.cwd.as_deref(), Some(Path::new("/")));
        assert!(matches!(
            spec.target,
            SpawnTarget::AdHocSubagent { ref role } if role == "planner"
        ));
    }
}
