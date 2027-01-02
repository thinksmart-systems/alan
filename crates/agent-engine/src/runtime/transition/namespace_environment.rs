//! Namespace-native environment available at the accepted-submission transition boundary.
//!
//! This module contains the file-operation environment used by the engine when
//! a turn is driven by a single aP namespace handle: input is read from
//! `/agent/<pid>/io/input`, generation is performed through `/mnt/llm`, tools are
//! spawned through `/proc/clone`, and state is written back to `/agent/<pid>`.

mod agent_files;
pub(crate) use agent_files::PendingActionPublication;
pub(crate) use agent_files::valid_project_directory;
mod ctl_commands;
pub(crate) use ctl_commands::{CtlCorrelation, RuntimeControlEvent};
mod tape_files;
pub(crate) use tape_files::NamespaceTapeWriter;
mod child_launch;
mod client;
mod decision;
mod evaluation;
mod event_streams;
mod evidence_read;
pub(crate) use decision::DecisionProvenance;
pub(crate) use decision::NamespaceDecisionConnection;
pub use decision::{NamespaceDecision, NamespaceDecisionFailure, NamespaceDecisionUncertainty};
pub(crate) use event_streams::{ChildEventWake, ChildEventWatchers};
pub(crate) use evidence_read::read_action_evidence;
mod generation;
pub use evaluation::{
    NamespaceEvaluation, NamespaceEvaluationFailure, NamespaceEvaluationUncertainty,
};
mod host_mount_requests;
mod operation_cleanup;
mod process_files;
pub(crate) use operation_cleanup::{NamespaceOperationCleanup, NamespaceOperationUncertainty};
mod tool_execution;

use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicU64},
};

use alan_ap::InProcessTransport;
use anyhow::Result;

type InputControls = (Option<String>, Option<alan_agent_protocol::ReasoningEffort>);

/// Configuration for one namespace-native Agent Process turn driver.
#[derive(Debug, Clone)]
pub struct NamespaceTurnRuntimeConfig {
    /// Absolute AgentFS path for the process, e.g. `/agent/1`.
    pub agent_path: String,
    /// Connection name under `/mnt/llm/connections`.
    pub llm_connection: String,
    /// Optional system prompt serialized into the llmfs request document.
    pub system_prompt: Option<String>,
}

impl NamespaceTurnRuntimeConfig {
    pub fn new(agent_path: impl Into<String>, llm_connection: impl Into<String>) -> Self {
        Self {
            agent_path: agent_path.into(),
            llm_connection: llm_connection.into(),
            system_prompt: None,
        }
    }

    pub fn with_system_prompt(mut self, system_prompt: impl Into<String>) -> Self {
        self.system_prompt = Some(system_prompt.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespaceTurnOutput {
    /// User input frame consumed from `io/input`.
    pub input: String,
    /// Assistant text accumulated from the llmfs `events` stream.
    pub response: String,
    /// Generation directory allocated by `/mnt/llm/connections/<conn>/clone`.
    pub generation_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NamespaceToolObservationFailure {
    Timeout,
    ResultUnavailable,
    Cancelled,
}

impl NamespaceToolObservationFailure {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::Timeout => "timeout with unknown effects",
            Self::ResultUnavailable => "result unavailable with unknown effects",
            Self::Cancelled => "cancelled with unknown effects",
        }
    }
}

/// A bounded observation failure after a Tool Process was spawned.
#[derive(Debug, thiserror::Error)]
#[error("Tool Process {pid}: {}", category.reason())]
pub(crate) struct NamespaceToolProcessError {
    pub(crate) pid: String,
    pub(crate) category: NamespaceToolObservationFailure,
    pub(crate) action_id: Option<String>,
    pub(crate) observed_read_paths: Vec<String>,
    pub(crate) observed_mcp_calls: Vec<String>,
}

/// Correlation and human-approval evidence for one Tool Action.
#[derive(Clone, Copy)]
pub(crate) struct NamespaceToolActionEvidence<'a> {
    pub(crate) call_id: &'a str,
    pub(crate) approval: &'a str,
    pub(crate) arguments: &'a serde_json::Value,
    pub(crate) submission_id: Option<&'a str>,
    pub(crate) capability: alan_agent_protocol::ToolCapability,
    pub(crate) current_cwd: Option<&'a std::path::Path>,
}

/// A yield/request record written by the engine under `requests/<id>/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespaceRequestRecord {
    pub kind: String,
    pub prompt: String,
    pub options: Option<String>,
}

impl NamespaceRequestRecord {
    pub fn new(kind: impl Into<String>, prompt: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            prompt: prompt.into(),
            options: None,
        }
    }

    pub fn with_options(mut self, options: impl Into<String>) -> Self {
        self.options = Some(options.into());
        self
    }
}

/// A tool/action record written by the engine under `actions/<id>/`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NamespaceActionRecord {
    pub name: String,
    pub status: String,
    pub output: Option<String>,
    pub result: Option<String>,
    pub approval: Option<String>,
    pub process: Option<String>,
}

impl NamespaceActionRecord {
    pub fn new(name: impl Into<String>, status: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: status.into(),
            output: None,
            result: None,
            approval: None,
            process: None,
        }
    }

    pub fn with_output(mut self, output: impl Into<String>) -> Self {
        self.output = Some(output.into());
        self
    }

    pub fn with_result(mut self, result: impl Into<String>) -> Self {
        self.result = Some(result.into());
        self
    }

    pub fn with_approval(mut self, approval: impl Into<String>) -> Self {
        self.approval = Some(approval.into());
        self
    }

    pub fn with_process(mut self, process: impl Into<String>) -> Self {
        self.process = Some(process.into());
        self
    }
}

/// Result of one namespace-native tool action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespaceToolActionOutput {
    pub action_id: String,
    pub pid: String,
    pub output: String,
    pub exit_code: i32,
    pub observed_read_paths: Vec<String>,
    pub observed_mcp_calls: Vec<String>,
    pub codemode_proposals: Vec<serde_json::Value>,
}

/// Namespace-backed environment for an Agent Process.
#[derive(Clone)]
pub struct NamespaceRuntimeEnvironment {
    pub(super) primary_boot: Option<uuid::Uuid>,
    pub(crate) task_budget_binding: crate::TaskBudgetBinding,
    pub(crate) operation_cleanup: NamespaceOperationCleanup,
    pub(crate) shadow_evaluation: Option<Arc<super::super::shadow_evaluation::ShadowEvaluation>>,
    pub(crate) work_publisher: Option<super::super::shadow_evaluation::EvaluationPublisher>,
    pub(crate) evaluation_publisher: Option<super::super::shadow_evaluation::EvaluationPublisher>,
    pub(crate) service_activation:
        Option<Arc<dyn super::super::service_activation::ServiceActivationAuthority>>,
    pub(crate) package_control:
        Option<Arc<dyn super::super::package_control::PackageControlAuthority>>,
    root: InProcessTransport,
    agent_path: String,
    llm_connection: String,
    strict_generation_role: bool,
    pub(crate) generation_provenance:
        Arc<std::sync::Mutex<Option<alan_agent_protocol::UiGenerationProvenance>>>,
    namespace_cwd: PathBuf,
    tool_process_context: Option<NamespaceToolProcessContext>,
    input_offset: Arc<AtomicU64>,
    control_offset: Arc<AtomicU64>,
    posture_authority_revision: Arc<AtomicU64>,
    smart_auto_extensions_enabled: Arc<std::sync::atomic::AtomicBool>,
    submission_response_schemas:
        Arc<std::sync::Mutex<std::collections::HashMap<String, serde_json::Value>>>,
    submission_controls: Arc<std::sync::Mutex<std::collections::HashMap<String, InputControls>>>,
    metrics: Option<crate::runtime::metrics::Sink>,
    action_recorder: Option<crate::rollout::RolloutRecorder>,
    child_run_registry: super::super::child_runs::ChildRunRegistry,
    async_workstreams: super::super::async_workstreams::AsyncWorkstreamRegistry,
    write_isolation_queue: super::super::write_isolation::SharedWriteQueueRegistry,
    pub(super) mcp_inbox: crate::runtime::mcp::McpInbox,
    codemode_mcp_proposal_port: Option<Arc<dyn crate::tools::CodemodeMcpProposalPort>>,
    workspace_isolation: Option<Arc<dyn super::super::write_isolation::WorkspaceIsolationPort>>,
    pub(crate) model_bindings:
        Arc<tokio::sync::Mutex<super::super::model_binding::ProcessBindings>>,
    // Active turn snapshot is independent of async catalog capture/selection. Never held across await.
    pub(crate) active_binding: Arc<
        std::sync::RwLock<
            Option<(
                super::super::model_binding::InputBinding,
                super::super::model_binding::CapturedCallable,
            )>,
        >,
    >,
}

/// Narrow file-native handle for one mounted LLM Connection.
#[derive(Clone)]
pub(crate) struct NamespaceGeneration {
    root: InProcessTransport,
    llm_connection: String,
    /// Optional explicit callable base path (e.g. a bound role `/mnt/llm/system1`);
    /// `None` derives `/mnt/llm/connections/<llm_connection>`.
    base_path: Option<String>,
    provenance_sink:
        Option<Arc<std::sync::Mutex<Option<alan_agent_protocol::UiGenerationProvenance>>>>,
    budget: Option<crate::agent_machine::task_budget::TaskBudget>,
    operation_cleanup: NamespaceOperationCleanup,
}

/// Narrow handle for files owned by one AgentFS process layout.
#[derive(Clone)]
pub(crate) struct NamespaceAgentFiles {
    root: InProcessTransport,
    agent_path: String,
    input_offset: Arc<AtomicU64>,
    control_offset: Arc<AtomicU64>,
    submission_response_schemas:
        Arc<std::sync::Mutex<std::collections::HashMap<String, serde_json::Value>>>,
    submission_controls: Arc<std::sync::Mutex<std::collections::HashMap<String, InputControls>>>,
    metrics: Option<crate::runtime::metrics::Sink>,
    action_recorder: Option<crate::rollout::RolloutRecorder>,
    async_workstreams: super::super::async_workstreams::AsyncWorkstreamRegistry,
}

impl NamespaceAgentFiles {
    pub(crate) fn agent_path(&self) -> &str {
        &self.agent_path
    }

    pub(crate) fn observe(&self, observation: crate::runtime::metrics::Observation) {
        if let Some(sink) = &self.metrics {
            sink(observation);
        }
    }

    pub(in crate::runtime) fn root_transport(&self) -> &InProcessTransport {
        &self.root
    }

    pub(in crate::runtime) fn async_workstreams(
        &self,
    ) -> &super::super::async_workstreams::AsyncWorkstreamRegistry {
        &self.async_workstreams
    }

    pub(in crate::runtime) fn record_tainted_action_evidence(
        &self,
        action_id: &str,
        provenance: crate::agent_machine::TaintProvenance,
    ) {
        self.async_workstreams.record_tainted_child_evidence(
            &self.agent_path,
            Some(action_id),
            None,
            provenance,
        );
    }

    /// Return up to one byte past the limit so callers can reject incomplete evidence.
    pub(in crate::runtime) async fn try_read_action_output(
        &self,
        action_id: &str,
        max_bytes: usize,
    ) -> Option<Vec<u8>> {
        let path = format!("{}/actions/{action_id}/output", self.agent_path);
        client::NamespaceClient::new(self.root.clone())
            .try_read_file_bounded(&path, max_bytes)
            .await
            .ok()?
    }
}

/// Narrow handle for lifecycle and stream files owned by the Process table.
#[derive(Clone)]
pub(crate) struct NamespaceProcessFiles {
    root: InProcessTransport,
    agent_path: String,
}

/// Narrow aP handle for logical Host Mount Service requests and status.
#[derive(Clone)]
pub(crate) struct NamespaceHostMountRequests {
    root: InProcessTransport,
}

pub(crate) use host_mount_requests::{HostMountTerminalResult, HostMountTerminalStatus};

/// Narrow handle for child Agent Process launch capabilities.
#[derive(Clone)]
pub(crate) struct NamespaceChildLaunch {
    pub(in crate::runtime) budget: crate::TaskBudgetBinding,
    llm_connection: String,
    namespace_cwd: PathBuf,
    process_files: NamespaceProcessFiles,
}

/// Narrow handle for Tool package discovery, policy capability, and execution.
#[derive(Clone)]
pub(crate) struct NamespaceToolExecution {
    operation_cleanup: NamespaceOperationCleanup,
    root: InProcessTransport,
    process_files: NamespaceProcessFiles,
    agent_files: NamespaceAgentFiles,
    tool_process_context: Option<NamespaceToolProcessContext>,
}

/// Narrow handle for Tool authorization authority snapshots and dedicated Guardian/Smart capture.
#[derive(Clone)]
pub(crate) struct NamespaceToolAuthorization {
    /// Process namespace root; holds the `/mnt/llm/{default,system1,system2}` role binds.
    root: InProcessTransport,
    model_bindings: Arc<tokio::sync::Mutex<super::super::model_binding::ProcessBindings>>,
    operation_cleanup: NamespaceOperationCleanup,
    tool_process_context: Option<NamespaceToolProcessContext>,
    posture_authority_revision: Arc<AtomicU64>,
}

impl NamespaceToolAuthorization {
    /// Decision handle for the bound `/mnt/llm/system1` role capability.
    ///
    /// System 1 smart approval reads this handle directly; the pool/account routing
    /// (and any pre-stream failover) happens behind llmfs, not in engine code.
    pub(crate) fn system1_decision_connection(&self) -> super::NamespaceDecisionConnection {
        self.role_decision_connection("system1")
    }

    pub(crate) fn role_decision_connection(
        &self,
        role: &str,
    ) -> super::NamespaceDecisionConnection {
        super::NamespaceDecisionConnection::from_role(
            self.root.clone(),
            role,
            self.operation_cleanup.clone(),
        )
    }

    pub(crate) fn authority_revision(&self) -> Option<u64> {
        let context = self.tool_process_context.as_ref()?;
        context.tool_runner.authority_revision(context.pid)
    }

    pub(crate) fn posture_authority_revision(&self) -> u64 {
        self.posture_authority_revision
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn git_push_delegations(&self) -> Vec<crate::policy::GitPushDelegationScope> {
        let Some(context) = &self.tool_process_context else {
            return Vec::new();
        };
        context.tool_runner.git_push_delegations(context.pid)
    }

    pub(crate) async fn capture_guardian_generation(
        &self,
        profile: &str,
    ) -> Result<NamespaceGeneration> {
        let authority = self
            .model_bindings
            .lock()
            .await
            .authority
            .clone()
            .ok_or_else(|| anyhow::anyhow!("guardian Connection authority unavailable"))?;
        let captured = authority.capture_guardian(profile).await?;
        Ok(NamespaceGeneration {
            root: captured.root,
            llm_connection: captured.connection,
            base_path: None,
            provenance_sink: None,
            budget: None,
            operation_cleanup: self.operation_cleanup.clone(),
        })
    }
}

#[derive(Clone)]
struct NamespaceToolProcessContext {
    pub(crate) pid: u64,
    pub(crate) tool_runner: crate::tools::ToolProcessRunner,
}

impl std::fmt::Debug for NamespaceRuntimeEnvironment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NamespaceRuntimeEnvironment")
            .field("agent_path", &self.agent_path)
            .field("llm_connection", &self.llm_connection)
            .finish_non_exhaustive()
    }
}

impl NamespaceRuntimeEnvironment {
    /// Per-input captures follow the Machine's acknowledged binding disposition.
    /// Never infer settlement from UI publication or from admitted-ID history.
    pub(crate) async fn reconcile_input_captures(
        &self,
        queue: &Arc<std::sync::Mutex<crate::agent_machine::input_queue::MachineInputQueue>>,
    ) {
        let mut bindings = self.model_bindings.lock().await;
        let queue = queue.lock().unwrap_or_else(|p| p.into_inner());
        bindings
            .captured
            .retain(|id, _| queue.bindings.contains_key(id));
    }
    pub fn new(
        root: InProcessTransport,
        agent_path: impl Into<String>,
        llm_connection: impl Into<String>,
    ) -> Self {
        Self {
            primary_boot: None,
            task_budget_binding: Default::default(),
            operation_cleanup: Default::default(),
            shadow_evaluation: None,
            evaluation_publisher: None,
            work_publisher: None,
            service_activation: None,
            package_control: None,
            root,
            agent_path: agent_path.into(),
            llm_connection: llm_connection.into(),
            namespace_cwd: PathBuf::from("/"),
            model_bindings: Default::default(),
            active_binding: Default::default(),
            strict_generation_role: false,
            generation_provenance: Default::default(),
            tool_process_context: None,
            input_offset: Arc::new(AtomicU64::new(0)),
            control_offset: Arc::new(AtomicU64::new(0)),
            posture_authority_revision: Arc::new(AtomicU64::new(0)),
            smart_auto_extensions_enabled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            submission_response_schemas: Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            submission_controls: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            metrics: None,
            action_recorder: None,
            child_run_registry: super::super::child_runs::ChildRunRegistry::default(),
            async_workstreams: super::super::async_workstreams::AsyncWorkstreamRegistry::new(),
            write_isolation_queue: super::super::write_isolation::SharedWriteQueueRegistry::new(),
            mcp_inbox: Default::default(),
            codemode_mcp_proposal_port: None,
            workspace_isolation: None,
        }
    }

    /// Attach a [`crate::runtime::write_isolation::WorkspaceIsolationPort`] for `worktree` / `cow_workspace` tiered write isolation.
    pub fn with_workspace_isolation_port(
        mut self,
        port: Arc<dyn super::super::write_isolation::WorkspaceIsolationPort>,
    ) -> Self {
        self.workspace_isolation = Some(port);
        self
    }

    /// Only the current primary project Root accepts explicit child creation.
    pub fn with_primary_boot(mut self, boot: uuid::Uuid) -> Self {
        self.primary_boot = Some(boot);
        self
    }

    /// Bind trusted Process ancestry supplied by Agent Runtime Service.
    pub fn with_task_budget_binding(mut self, binding: crate::TaskBudgetBinding) -> Self {
        self.task_budget_binding = binding;
        self.sync_codemode_decision_port();
        self
    }

    /// Bind the Alan OS working directory selected by Agent Runtime Service.
    pub fn with_namespace_cwd(mut self, namespace_cwd: impl Into<PathBuf>) -> Self {
        self.namespace_cwd = namespace_cwd.into();
        self
    }

    pub(crate) fn change_process_directory(&mut self, path: &std::path::Path) -> Result<PathBuf> {
        let namespace_cwd = self.tool_execution().change_process_directory(path)?;
        self.namespace_cwd = namespace_cwd.clone();
        Ok(namespace_cwd)
    }

    /// Attach the Connection-owned authority scoped to this Process profile.
    pub fn with_connection_authority(
        self,
        authority: Arc<dyn super::super::model_binding::ConnectionAuthority>,
    ) -> Self {
        if let Ok(mut bindings) = self.model_bindings.try_lock() {
            bindings.authority = Some(authority);
        } else {
            tracing::error!("model_bindings unexpectedly contended in with_connection_authority");
        }
        self
    }

    /// Attach the Root-only host service-activation authority.
    pub fn with_service_activation_authority(
        mut self,
        authority: Arc<dyn super::super::service_activation::ServiceActivationAuthority>,
    ) -> Self {
        self.service_activation = Some(authority);
        self
    }

    pub(crate) fn service_activation(
        &self,
    ) -> Option<&Arc<dyn super::super::service_activation::ServiceActivationAuthority>> {
        self.service_activation.as_ref()
    }

    /// Attach the Root-only host package search & staging authority.
    pub fn with_package_control_authority(
        mut self,
        authority: Arc<dyn super::super::package_control::PackageControlAuthority>,
    ) -> Self {
        self.package_control = Some(authority);
        self
    }

    pub(crate) fn package_control(
        &self,
    ) -> Option<&Arc<dyn super::super::package_control::PackageControlAuthority>> {
        self.package_control.as_ref()
    }

    /// Use the role surface exclusively, including while the role is withheld.
    pub fn with_default_generation_role(mut self) -> Self {
        self.strict_generation_role = true;
        self
    }

    pub(crate) fn has_default_generation_role(&self) -> bool {
        self.strict_generation_role
    }

    pub(crate) fn generation(&self) -> NamespaceGeneration {
        use super::super::model_binding::DEFAULT_GENERATION_ROLE;
        if let Some((_, callable)) = &*self
            .active_binding
            .read()
            .unwrap_or_else(|p| p.into_inner())
        {
            return NamespaceGeneration {
                root: callable.root.clone(),
                llm_connection: callable.connection.clone(),
                base_path: (self.strict_generation_role
                    || callable.connection == DEFAULT_GENERATION_ROLE)
                    .then(|| DEFAULT_GENERATION_ROLE.to_string()),
                provenance_sink: Some(self.generation_provenance.clone()),
                budget: None,
                operation_cleanup: self.operation_cleanup.clone(),
            };
        }
        NamespaceGeneration {
            root: self.root.clone(),
            llm_connection: self.llm_connection.clone(),
            base_path: self
                .strict_generation_role
                .then(|| DEFAULT_GENERATION_ROLE.to_string()),
            provenance_sink: Some(self.generation_provenance.clone()),
            budget: None,
            operation_cleanup: self.operation_cleanup.clone(),
        }
    }

    pub(crate) fn with_action_recorder(
        mut self,
        recorder: Option<crate::rollout::RolloutRecorder>,
    ) -> Self {
        self.action_recorder = recorder;
        self
    }

    pub(crate) fn take_submission_response_schema(
        &self,
        submission_id: &str,
    ) -> Option<serde_json::Value> {
        self.submission_response_schemas
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(submission_id)
    }

    pub(crate) fn submission_controls(&self, submission_id: &str) -> InputControls {
        self.submission_controls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(submission_id)
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn take_submission_reasoning_effort(
        &self,
        submission_id: &str,
    ) -> Option<alan_agent_protocol::ReasoningEffort> {
        self.agent_files()
            .take_submission_reasoning_effort(submission_id)
    }

    pub(crate) fn agent_files(&self) -> NamespaceAgentFiles {
        NamespaceAgentFiles {
            root: self.root.clone(),
            agent_path: self.agent_path.clone(),
            input_offset: Arc::clone(&self.input_offset),
            control_offset: Arc::clone(&self.control_offset),
            submission_response_schemas: Arc::clone(&self.submission_response_schemas),
            submission_controls: Arc::clone(&self.submission_controls),
            metrics: self.metrics.clone(),
            action_recorder: self.action_recorder.clone(),
            async_workstreams: self.async_workstreams.clone(),
        }
    }

    pub(crate) fn process_files(&self) -> NamespaceProcessFiles {
        NamespaceProcessFiles {
            root: self.root.clone(),
            agent_path: self.agent_path.clone(),
        }
    }

    pub(crate) fn host_mount_requests(&self) -> NamespaceHostMountRequests {
        NamespaceHostMountRequests {
            root: self.root.clone(),
        }
    }

    pub(crate) fn child_launch(&self) -> NamespaceChildLaunch {
        NamespaceChildLaunch {
            budget: self.task_budget_binding.clone(),
            llm_connection: self.llm_connection.clone(),
            namespace_cwd: self.namespace_cwd.clone(),
            process_files: self.process_files(),
        }
    }

    pub(crate) fn tool_execution(&self) -> NamespaceToolExecution {
        NamespaceToolExecution {
            operation_cleanup: self.operation_cleanup.clone(),
            root: self.root.clone(),
            process_files: self.process_files(),
            agent_files: self.agent_files(),
            tool_process_context: self.tool_process_context.clone(),
        }
    }

    pub(crate) fn tool_authorization(&self) -> NamespaceToolAuthorization {
        NamespaceToolAuthorization {
            root: self.root.clone(),
            model_bindings: Arc::clone(&self.model_bindings),
            operation_cleanup: self.operation_cleanup.clone(),
            tool_process_context: self.tool_process_context.clone(),
            posture_authority_revision: Arc::clone(&self.posture_authority_revision),
        }
    }

    /// Update the invocation's active trust posture on the attached Tool Process runner.
    pub(crate) fn set_trust_posture(&self, trust_posture: crate::policy::TrustPosture) {
        self.smart_auto_extensions_enabled.store(
            trust_posture == crate::policy::TrustPosture::ConfinedSmart,
            std::sync::atomic::Ordering::Release,
        );
        if let Some(context) = &self.tool_process_context {
            context
                .tool_runner
                .register_process_trust_posture(context.pid, trust_posture);
        }
    }

    pub(crate) fn smart_auto_extensions_enabled(&self) -> Arc<std::sync::atomic::AtomicBool> {
        Arc::clone(&self.smart_auto_extensions_enabled)
    }

    /// Bump the monotonic posture authority revision when downgrading trust posture
    /// so subsequent authorization checks observe a fresh authority epoch.
    pub(crate) fn bump_posture_authority_revision(&self) -> u64 {
        self.posture_authority_revision
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            .saturating_add(1)
    }

    /// Bind the invocation's explicit trust posture on the attached Tool Process runner.
    #[cfg(test)]
    pub(crate) fn with_trust_posture(self, trust_posture: crate::policy::TrustPosture) -> Self {
        self.set_trust_posture(trust_posture);
        self
    }

    /// Bind active policy, governance, policy hook, trust posture, and context taint snapshot
    /// onto the attached Tool Process runner for fail-closed `codemode` read-only MCP checks.
    pub(crate) fn with_runtime_tool_policy(
        self,
        runtime_config: &crate::runtime::RuntimeConfig,
        context_taint: &crate::agent_machine::ContextTaintState,
    ) -> Self {
        self.set_trust_posture(runtime_config.trust_posture);
        if let Some(context) = &self.tool_process_context {
            context.tool_runner.register_process_tool_policy(
                context.pid,
                crate::tools::ProcessToolPolicyState {
                    policy_engine: runtime_config.policy_engine.clone(),
                    governance: runtime_config.governance.clone(),
                    tool_policy_hook: runtime_config.tool_policy_hook.clone(),
                    context_taint: context_taint.clone(),
                },
            );
        }
        self
    }

    /// Read bounded non-authoritative `AGENTS.md`/`CLAUDE.md` knowledge from explicitly
    /// mounted workspace roots in this Process namespace.
    pub(crate) async fn read_project_knowledge_section(&self) -> Option<String> {
        let ctx = self.tool_process_context.as_ref()?;
        let mut roots = ctx.tool_runner.project_knowledge_roots(ctx.pid);
        if roots.is_empty() {
            // If an authoritative HostMountService returned empty, grants are inactive/revoked.
            if ctx.tool_runner.authority_revision(ctx.pid).is_some() {
                return None;
            }
            let binding = self.tool_execution().execution_binding()?;
            if !binding.has_adapter() {
                return None;
            }
            let cwd = binding.namespace_cwd;
            if cwd.starts_with("/mnt/") && !cwd.starts_with("/mnt/llm") {
                roots.push(cwd);
            }
        }
        if roots.is_empty() {
            return None;
        }
        let client = client::NamespaceClient::new(self.root.clone());
        let mut seen = std::collections::BTreeSet::new();
        let mut docs = Vec::new();
        for root in roots {
            if !seen.insert(root.clone()) {
                continue;
            }
            for filename in crate::prompts::project_knowledge::PROJECT_KNOWLEDGE_FILENAMES {
                let ns_path = root.join(filename);
                let ns_str = ns_path.to_string_lossy();
                let Ok(Some(raw)) = client
                    .try_read_file_bounded(
                        &ns_str,
                        crate::prompts::project_knowledge::PROJECT_KNOWLEDGE_MAX_FILE_BYTES,
                    )
                    .await
                else {
                    continue;
                };
                if let Some((content, truncated)) =
                    crate::prompts::project_knowledge::bound_project_knowledge_bytes(&raw)
                {
                    docs.push(
                        crate::prompts::project_knowledge::ProjectKnowledgeDocument {
                            filename: (*filename).to_string(),
                            namespace_path: ns_str.into_owned(),
                            content,
                            truncated,
                        },
                    );
                }
            }
        }
        crate::prompts::project_knowledge::render_project_knowledge_section(&docs)
    }

    /// Bind transition-local Tool execution to its already-created Process.
    pub fn with_tool_process_context(
        mut self,
        pid: u64,
        tool_runner: crate::tools::ToolProcessRunner,
    ) -> Self {
        self.tool_process_context = Some(NamespaceToolProcessContext { pid, tool_runner });
        self.sync_codemode_decision_port();
        self
    }

    fn sync_codemode_decision_port(&self) {
        if let Some(context) = &self.tool_process_context {
            let port = Arc::new(crate::tools::NamespaceSystem1DecisionPort::new(
                self.root.clone(),
                self.operation_cleanup.clone(),
                self.task_budget_binding.clone(),
            ));
            context
                .tool_runner
                .register_process_codemode_decision_port(context.pid, port);
        }
    }

    pub(crate) fn llm_connection_name(&self) -> &str {
        &self.llm_connection
    }

    pub fn agent_path(&self) -> &str {
        &self.agent_path
    }

    /// Process-local projection registry for delegated child Agent Processes.
    pub(crate) fn child_run_registry(&self) -> &super::super::child_runs::ChildRunRegistry {
        &self.child_run_registry
    }

    /// Process-local registry for in-instance asynchronously running child workstreams.
    pub fn async_workstreams(&self) -> &super::super::async_workstreams::AsyncWorkstreamRegistry {
        &self.async_workstreams
    }

    /// Per-grant FIFO queue registry serializing `shared_queue` writers.
    pub fn write_isolation_queue(
        &self,
    ) -> &super::super::write_isolation::SharedWriteQueueRegistry {
        &self.write_isolation_queue
    }

    /// Optional Host-agnostic CoW / `git worktree` isolation port.
    pub fn workspace_isolation(
        &self,
    ) -> Option<&Arc<dyn super::super::write_isolation::WorkspaceIsolationPort>> {
        self.workspace_isolation.as_ref()
    }

    /// The Host may wire a file bridge to this Process only.
    pub fn mcp_inbox(&self) -> crate::runtime::mcp::McpInbox {
        self.mcp_inbox.clone()
    }

    /// Attach the Process-scoped `mcp2fs` proposal preparation port for `codemode` `mcp_call`
    /// proposals (Host-minted `Uuid` `effect_id` and `schema_revision` validation).
    pub fn with_codemode_mcp_proposal_port(
        mut self,
        port: Arc<dyn crate::tools::CodemodeMcpProposalPort>,
    ) -> Self {
        self.codemode_mcp_proposal_port = Some(port);
        self
    }

    pub(crate) fn codemode_mcp_proposal_port(
        &self,
    ) -> Option<&Arc<dyn crate::tools::CodemodeMcpProposalPort>> {
        self.codemode_mcp_proposal_port.as_ref()
    }

    /// Attach a nonblocking Host observer to this Process before launch.
    pub fn with_metrics(
        mut self,
        sink: impl Fn(crate::runtime::metrics::Observation) + Send + Sync + 'static,
    ) -> Self {
        self.metrics = Some(Arc::new(sink));
        self
    }

    pub fn root_transport(&self) -> InProcessTransport {
        self.root.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespaceLlmCapabilities {
    pub provider: String,
    pub capabilities: alan_llm::ProviderCapabilities,
}

/// A minimal namespace-native runtime for one agent process.
pub struct NamespaceTurnRuntime {
    environment: NamespaceRuntimeEnvironment,
    config: NamespaceTurnRuntimeConfig,
}

impl NamespaceTurnRuntime {
    pub fn new(root: InProcessTransport, config: NamespaceTurnRuntimeConfig) -> Self {
        let environment = NamespaceRuntimeEnvironment::new(
            root,
            config.agent_path.clone(),
            config.llm_connection.clone(),
        );
        Self {
            environment,
            config,
        }
    }

    /// Read the current root-hash checkpoint for this runtime's `machine/tape`.
    pub async fn current_tape_checkpoint(&self) -> Result<String> {
        self.environment
            .agent_files()
            .current_tape_checkpoint()
            .await
    }
}

#[cfg(test)]
mod tests;
