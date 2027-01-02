//! Agent Runtime Service implementation of the `/bin/alan-agent` Process image.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use alan_agent_engine::{
    AgentExecutableRequest, AgentExecutableStatus, ContentPart, Op, RuntimeHandle, SpawnHandle,
    Submission, spawn_with_namespace_environment,
    tools::{ToolExecutionAuthority, ToolProcessRunner},
};
use alan_ap::{Fid, FileServer, InProcessTransport, OpenMode};
use alan_kernel::{
    Access, ExecNamespaceManifest, ExecSpec, LiveNamespace, Pid, ProcessInvocation, ProcessOutcome,
};
use anyhow::{Context, Result, ensure};

use crate::{
    BootUnit, ConnectionService, HostMountService, ProcessLaunchContext,
    mcpfs::binding::bind_read_only_port,
    process_runner::SystemProcessRunner,
    runtime::{namespace_with_package_references, service_activation::ServiceActivationDeps},
};

mod artifacts;
mod child_template;
mod child_wait;
mod helpers;
#[path = "agent_runtime/history_discovery.rs"]
mod history_discovery;
pub use history_discovery::{recorded_project_question, recorded_project_reply};
mod pause_answer;
mod pause_record;
mod process_cleanup;
mod project_work;
mod resume_content;
#[path = "agent_runtime/root_recovery.rs"]
mod root_recovery;
mod session_history;

use child_template::child_template;
use helpers::{commit_clone, project_boot_unit_namespace, read_clone_pid, validate_process_cwd};
#[cfg(test)]
use helpers::{resolve_child_connection, validate_child_memory_mount};
pub(crate) mod sessions;
mod template;

use child_wait::{
    process_error, wait_for_child_terminal, wait_for_process_exit, wait_for_root_stop,
};
use process_cleanup::ProcessCleanup;
use resume_content::resume_content;
pub(crate) use template::{RootAgentProcess, RootAgentTemplate};

const AGENT_EXECUTABLE: &str = "/bin/alan-agent";

pub(crate) struct AgentRuntimeService {
    boot_id: uuid::Uuid,
    pub(crate) metrics: crate::metrics::Hub,
    procfs: alan_kernel::ProcFs,
    agent_root: Arc<alan_agentfs::AgentRootFs>,
    host_mount: Arc<HostMountService>,
    connection: Arc<ConnectionService>,
    tool_runner: ToolProcessRunner,
    pending_roots: Mutex<HashMap<u64, PendingRootLaunch>>,
    session_stops: Mutex<sessions::SessionStopMap>,
    process_templates: Mutex<HashMap<u64, RootAgentTemplate>>,
    root_runtime_handles: Mutex<HashMap<u64, RuntimeHandle>>,
    current_root_rollout: Mutex<root_recovery::RootRolloutState>,
    last_root_template: Mutex<Option<RootAgentTemplate>>,
    active_root_pid: Mutex<Option<u64>>,
    next_root_rollout: Mutex<Option<history_discovery::PendingRootRolloutSwitch>>,
    history_bound: tokio::sync::OnceCell<()>,
    pub(crate) service_activation: std::sync::OnceLock<ServiceActivationDeps>,
    pub(crate) workspace_isolation_port:
        std::sync::OnceLock<Arc<dyn alan_agent_engine::WorkspaceIsolationPort>>,
    pub(crate) workstation_read_root: std::sync::OnceLock<Arc<dyn crate::HostMountExport>>,
    pub(crate) catalog: std::sync::OnceLock<Arc<crate::CatalogService>>,
}

struct PendingRootLaunch {
    template: RootAgentTemplate,
    namespace: LiveNamespace,
    ready: tokio::sync::oneshot::Sender<std::result::Result<(), String>>,
    stop: tokio::sync::oneshot::Receiver<()>,
    is_primary_root: bool,
    parent_for_host_mounts: Option<Pid>,
    external_trigger: bool,
}

struct AgentLaunch {
    template: RootAgentTemplate,
    namespace: LiveNamespace,
    request: Option<AgentExecutableRequest>,
    ready: Option<tokio::sync::oneshot::Sender<std::result::Result<(), String>>>,
    stop: Option<tokio::sync::oneshot::Receiver<()>>,
    is_primary_root: bool,
    parent_for_host_mounts: Option<Pid>,
    external_trigger: bool,
}

impl AgentRuntimeService {
    pub(crate) fn new(
        boot_id: uuid::Uuid,
        procfs: alan_kernel::ProcFs,
        agent_root: Arc<alan_agentfs::AgentRootFs>,
        host_mount: Arc<HostMountService>,
        connection: Arc<ConnectionService>,
        tool_runner: ToolProcessRunner,
    ) -> Arc<Self> {
        Arc::new(Self {
            boot_id,
            procfs,
            agent_root,
            host_mount,
            connection,
            tool_runner,
            metrics: Default::default(),
            pending_roots: Mutex::new(HashMap::new()),
            session_stops: Mutex::new(HashMap::new()),
            process_templates: Mutex::new(HashMap::new()),
            root_runtime_handles: Mutex::new(HashMap::new()),
            current_root_rollout: Mutex::new(root_recovery::RootRolloutState::NotStarted),
            last_root_template: Mutex::new(None),
            active_root_pid: Mutex::new(None),
            next_root_rollout: Mutex::new(None),
            history_bound: tokio::sync::OnceCell::new(),
            service_activation: std::sync::OnceLock::new(),
            workspace_isolation_port: std::sync::OnceLock::new(),
            workstation_read_root: std::sync::OnceLock::new(),
            catalog: std::sync::OnceLock::new(),
        })
    }

    pub(crate) fn process_trust_posture(
        &self,
        pid: Pid,
    ) -> Option<alan_agent_engine::TrustPosture> {
        self.tool_runner.process_trust_posture(pid.as_u64())
    }

    pub(crate) fn active_root_pid(&self) -> Option<u64> {
        *self
            .active_root_pid
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn process_runner(self: &Arc<Self>) -> Arc<SystemProcessRunner> {
        Arc::new(SystemProcessRunner::new(
            Some(Arc::downgrade(self)),
            Some(self.tool_runner.clone()),
        ))
    }

    pub(crate) async fn launch_root(
        self: &Arc<Self>,
        parent_pid: Pid,
        system_namespace: &LiveNamespace,
        unit: &BootUnit,
        template: &RootAgentTemplate,
    ) -> Result<RootAgentProcess> {
        ensure!(
            unit.executable == AGENT_EXECUTABLE,
            "Root Agent Boot Unit must execute {AGENT_EXECUTABLE}"
        );
        self.ensure_history_service_bound().await;
        let mut template = template.clone();
        template.task_budget_binding = Default::default();
        self.prepare_root_template_recovery(&mut template).await?;
        let source = namespace_with_package_references(
            system_namespace.snapshot(),
            &mut template.launch_context,
        )?;
        let namespace = project_boot_unit_namespace(&source.snapshot(), unit)?;
        let live_namespace = LiveNamespace::new(namespace);
        let procfs = self.procfs.clone().with_runner(self.process_runner());
        let spawner = procfs.for_live_spawner(
            Some(parent_pid),
            live_namespace.clone(),
            template.launch_context.credentials.clone(),
        );
        let fid = next_agent_fid();
        spawner
            .walk(Fid::ROOT, fid, &["clone".to_string()])
            .await
            .context("walk Root Agent /proc/clone")?;
        spawner
            .open(fid, OpenMode::ReadWrite)
            .await
            .context("open Root Agent /proc/clone")?;
        let pid = read_clone_pid(&spawner, fid).await?;
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        self.pending_roots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                pid.as_u64(),
                PendingRootLaunch {
                    template: template.clone(),
                    namespace: live_namespace.clone(),
                    ready: ready_tx,
                    stop: stop_rx,
                    is_primary_root: true,
                    parent_for_host_mounts: None,
                    external_trigger: false,
                },
            );
        let descriptors = unit
            .descriptors
            .iter()
            .map(|descriptor| (descriptor.number, descriptor.path.clone()))
            .collect();
        let (namespace_snapshot, namespace_generation) = live_namespace.snapshot_with_generation();
        let exec = ExecSpec {
            executable: AGENT_EXECUTABLE.to_string(),
            args: Vec::new(),
            namespace: ExecNamespaceManifest::from_snapshot(
                &namespace_snapshot,
                namespace_generation,
            ),
            descriptors,
            link_parent: false,
        };
        if let Err(error) = commit_clone(&spawner, fid, &exec).await {
            self.pending_roots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&pid.as_u64());
            return Err(error);
        }
        let root = InProcessTransport::new(Arc::new(alan_kernel::MountFs::from_live_namespace(
            live_namespace,
        )));
        Ok(RootAgentProcess {
            pid,
            namespace: root,
            ready: Some(ready_rx),
            stop: Some(stop_tx),
        })
    }

    pub(crate) async fn detach_root(
        &self,
        mut root: RootAgentProcess,
        exit_code: i32,
    ) -> Result<()> {
        root.stop.take();
        self.procfs.record_exit(root.pid, exit_code).await;
        self.release_process(root.pid).await
    }

    pub(crate) async fn shutdown_root(&self, mut root: RootAgentProcess) -> Result<()> {
        if let Some(stop) = root.stop.take() {
            let _ = stop.send(());
        }
        wait_for_process_exit(&self.procfs, root.pid, Duration::from_secs(12)).await?;
        self.release_process(root.pid).await
    }

    pub(crate) async fn run_agent_process(
        self: &Arc<Self>,
        invocation: ProcessInvocation,
    ) -> ProcessOutcome {
        if invocation.exec.executable != AGENT_EXECUTABLE {
            return ProcessOutcome::exited(127, b"alan-agent: executable mismatch\n");
        }
        let mut cleanup = ProcessCleanup::new(Arc::downgrade(self), invocation.pid);
        let mut launch = match self.prepare_launch(&invocation) {
            Ok(launch) => launch,
            Err(error) => return process_error(error),
        };
        cleanup.bind_budget(launch.template.task_budget_binding.clone());
        let result = self.run_prepared_agent(&invocation, &mut launch).await;
        if let Err(error) = &result
            && let Some(ready) = launch.ready.take()
        {
            let _ = ready.send(Err(format!("{error:#}")));
        }
        match result {
            Ok(outcome) => outcome,
            Err(error) => process_error(error),
        }
    }

    fn prepare_launch(&self, invocation: &ProcessInvocation) -> Result<AgentLaunch> {
        if invocation.exec.args.is_empty() {
            let pending = self
                .pending_roots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&invocation.pid.as_u64())
                .context("Root Agent Process has no pending launch template")?;
            return Ok(AgentLaunch {
                template: pending.template,
                namespace: pending.namespace,
                request: None,
                ready: Some(pending.ready),
                stop: Some(pending.stop),
                is_primary_root: pending.is_primary_root,
                parent_for_host_mounts: pending.parent_for_host_mounts,
                external_trigger: pending.external_trigger,
            });
        }
        ensure!(
            invocation.exec.args.len() == 1,
            "alan-agent accepts one serialized SpawnSpec request"
        );
        let request: AgentExecutableRequest = serde_json::from_str(&invocation.exec.args[0])
            .context("parse /bin/alan-agent SpawnSpec request")?;
        let parent_pid = invocation
            .parent
            .context("child Agent Process has no parent Process")?;
        let parent = self
            .process_templates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&parent_pid.as_u64())
            .cloned()
            .context("parent Agent Process has no runtime template")?;
        request.spawn.validate_agent_process_launch()?;
        let policy = &request.spawn.runtime_overrides;
        let mut remaining: std::collections::BTreeSet<&str> =
            policy.allowed_mounts.iter().map(String::as_str).collect();
        for (path, access) in invocation.namespace.describe() {
            ensure!(
                path != crate::REVERSE_EXPORT_MOUNT_PREFIX && !path.starts_with("/mnt/term/"),
                "reverse terminal mount `{path}` cannot be inherited by child Agent Process"
            );
            let ro = access == Access::ReadOnly;
            let mem = path == "/mnt/mem" && request.spawn.has_handle(SpawnHandle::Memory);
            let catalog_ro = ro
                && path == crate::catalog::MOUNT_PATH
                && self.catalog.get().is_some_and(|catalog| {
                    matches!(
                        invocation.namespace.union_at(&path).as_slice(),
                        [one] if catalog.owns_mount(one)
                    )
                });
            if (path != "/mnt" && !path.starts_with("/mnt/"))
                || matches!(
                    path.as_str(),
                    "/mnt/host-mount"
                        | "/mnt/llm"
                        | "/mnt/llm/default"
                        | "/mnt/llm/system1"
                        | "/mnt/llm/system2"
                )
                || (ro && (path == "/mnt/route" || mem))
                || catalog_ro
            {
                continue;
            }
            ensure!(
                remaining.remove(path.as_str()),
                "service outside its allowlist"
            );
            ensure!(
                !policy.read_only || ro,
                "read-only child got writable mount"
            );
            let mounts = invocation.namespace.union_at(&path);
            let owned = matches!(mounts.as_slice(), [one] if if path == crate::metrics::PATH {
                self.metrics.owns(parent_pid.as_u64(), one)
            } else if path.starts_with("/mnt/mcp/") {
                parent.launch_context.mcp_mounts.get(&path).is_some_and(|b| b.owns(one))
            } else {
                self.service_activation.get().is_some_and(|d| d.fileserver_manager.owns_mount(&path, one))
            });
            ensure!(owned, "service binding unavailable for delegation");
        }
        ensure!(remaining.is_empty(), "requested mount missing from child");
        let mut template = child_template(&parent, invocation, &request)?;
        let ns = crate::mcpfs::binding::delegated(
            &mut template.launch_context,
            &invocation.namespace,
            &policy.allowed_mounts,
        )?;
        let external_trigger = request.spawn.runtime_overrides.external_trigger;
        Ok(AgentLaunch {
            template,
            namespace: LiveNamespace::new(ns),
            request: Some(request),
            ready: None,
            stop: None,
            is_primary_root: false,
            parent_for_host_mounts: Some(parent_pid),
            external_trigger,
        })
    }

    async fn run_prepared_agent(
        self: &Arc<Self>,
        invocation: &ProcessInvocation,
        launch: &mut AgentLaunch,
    ) -> Result<ProcessOutcome> {
        let pid = invocation.pid;
        let parent = launch
            .request
            .as_ref()
            .and(invocation.parent)
            .or(launch.parent_for_host_mounts)
            .map(|p| p.as_u64());
        let metrics = self.metrics.start(
            pid.as_u64(),
            parent,
            launch
                .request
                .as_ref()
                .and_then(|request| request.workstream_name.as_deref()),
            &launch.namespace,
        );
        let credentials = invocation.credentials.clone();
        launch.namespace.replace_mount(
            "/mnt/llm",
            InProcessTransport::new(Arc::new(
                self.connection
                    .capture_connection(&launch.template.llm_connection)
                    .await?,
            )),
            Access::ReadWrite,
        );
        if launch.request.is_none() {
            if let Some(parent) = launch.parent_for_host_mounts {
                let templates = self
                    .process_templates
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let parent = templates
                    .get(&parent.as_u64())
                    .context("parent Agent Process has no runtime template")?;
                launch.template.llm_roles = Arc::new(std::sync::Mutex::new(
                    parent
                        .llm_roles
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .narrow(&invocation.namespace),
                ));
            } else if let Some(llmfs) = self.connection.shared_llmfs().await {
                launch.template.llm_roles = Arc::new(std::sync::Mutex::new(
                    crate::connection::roles::RoleMounts::root(
                        llmfs,
                        &self.connection.role_bindings(),
                    ),
                ));
            }
        }
        launch
            .template
            .llm_roles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mount(&launch.namespace);
        let launch_origin =
            crate::ProcessLaunchOrigin::from_external_trigger(launch.external_trigger);
        if let Some(parent) = launch.parent_for_host_mounts {
            let requested_mounts = launch
                .request
                .as_ref()
                .map(|request| request.spawn.host_mounts.as_slice())
                .unwrap_or(&[]);
            self.host_mount.register_child_process_with_origin(
                parent,
                pid,
                launch.namespace.clone(),
                requested_mounts,
                launch_origin,
            )?;
        } else {
            self.host_mount.register_process_with_origin(
                pid,
                launch.namespace.clone(),
                launch_origin,
            );
            if launch.is_primary_root
                && let Some(export) = self.workstation_read_root.get()
            {
                self.host_mount
                    .project_workstation_read_root(pid, Arc::clone(export))?;
            }
        }
        let project = if let Some(binding) = launch.template.project.take() {
            ensure!(
                !launch.is_primary_root
                    && !launch.external_trigger
                    && launch.parent_for_host_mounts.is_none()
                    && launch.request.is_none(),
                "invalid project session"
            );
            binding.prepare(pid, &self.host_mount, &mut launch.template)?
        } else {
            None
        };
        if launch.request.is_none()
            && let Some(catalog) = self.catalog.get()
        {
            launch.namespace.replace_mount(
                crate::catalog::MOUNT_PATH,
                catalog.mount_transport(),
                Access::ReadOnly,
            );
        }
        self.host_mount.set_process_package_scripts(
            pid,
            launch
                .template
                .launch_context
                .package_script_projections
                .clone(),
        );
        validate_process_cwd(&launch.namespace, &launch.template.launch_context.cwd)?;
        self.tool_runner
            .register_process_authority(pid.as_u64(), self.host_mount.clone());
        launch.namespace.replace_mount(
            "/mnt/host-mount",
            InProcessTransport::new(self.host_mount.file_server_for_process(pid.as_u64())),
            if launch.template.task_budget_binding.is_worker() {
                Access::ReadOnly
            } else {
                Access::ReadWrite
            },
        );
        if self.connection.has_profile(&launch.template.llm_connection) {
            self.connection
                .select(pid.as_u64(), &launch.template.llm_connection)?;
        }

        let agent = Arc::new(alan_agentfs::AgentFs::new());
        if let Some(request) = launch.request.as_ref() {
            let role = match &request.spawn.target {
                alan_agent_engine::SpawnTarget::AdHocSubagent { role } => Some(role.as_str()),
                alan_agent_engine::SpawnTarget::PackageChildAgent { export_name, .. } => {
                    Some(export_name.as_str())
                }
                alan_agent_engine::SpawnTarget::DefinitionDescriptor { descriptor } => {
                    Some(descriptor.as_str())
                }
            };
            if let Err(err) = agent
                .publish_identity(request.workstream_name.as_deref(), role)
                .await
            {
                tracing::warn!(pid = pid.as_u64(), ?err, "failed to publish agent identity");
            }
        }
        self.agent_root
            .bind_process(pid.as_u64().to_string(), agent.clone())
            .await;
        if launch.is_primary_root {
            self.agent_root
                .set_root_process(pid.as_u64().to_string())
                .await;
        }
        let actor_view = if launch.request.is_some() || launch.parent_for_host_mounts.is_some() {
            alan_agentfs::AgentActorView::Child {
                self_pid: pid.as_u64().to_string(),
            }
        } else {
            alan_agentfs::AgentActorView::Engine {
                self_pid: pid.as_u64().to_string(),
            }
        };
        launch.namespace.replace_mount(
            "/agent",
            InProcessTransport::new(self.agent_root.actor_view(actor_view)),
            Access::ReadWrite,
        );

        let runtime_procfs = self.procfs.clone().with_runner(self.process_runner());
        runtime_procfs
            .bind_live_namespace(pid, launch.namespace.clone())
            .await;
        launch.namespace.replace_mount(
            "/proc",
            InProcessTransport::new(Arc::new(runtime_procfs.for_live_spawner(
                Some(pid),
                launch.namespace.clone(),
                credentials.clone(),
            ))),
            Access::ReadWrite,
        );
        if let Some(request) = &launch.request {
            self.host_mount
                .bind_guest_services(pid, &request.spawn.runtime_overrides.allowed_mounts)?;
        }
        let root = InProcessTransport::new(Arc::new(alan_kernel::MountFs::from_live_namespace(
            launch.namespace.clone(),
        )));
        launch.template.launch_context = launch
            .template
            .launch_context
            .rebound_live(launch.namespace.clone(), credentials);
        launch.template.process.namespace_cwd = PathBuf::from(&launch.template.launch_context.cwd);
        self.register_tool_execution_binding(
            pid,
            &launch.template.launch_context,
            launch
                .template
                .process
                .store_bindings
                .as_ref()
                .map(|stores| stores.tmp.clone()),
        )?;
        let evaluator = if let Some(selection) = &launch.template.input_shadow {
            Some(
                self.connection
                    .capture_evaluation(&selection.profile, &launch.namespace)
                    .await?,
            )
        } else {
            None
        };
        let effective_core = alan_agent_engine::runtime::effective_core_config_for_runtime(
            &launch.template.process,
        )?;
        let role_generation = self
            .connection
            .role_generation_enabled(&launch.template.llm_connection)
            .await;
        let allow_profile_switch = launch.template.allow_profile_switch
            && !launch.external_trigger
            && launch.request.is_none()
            && launch.parent_for_host_mounts.is_none();
        let mut environment = alan_agent_engine::runtime::NamespaceRuntimeEnvironment::new(
            root.clone(),
            format!("/agent/{}", pid.as_u64()),
            launch.template.llm_connection.clone(),
        )
        .with_task_budget_binding(launch.template.task_budget_binding.clone())
        .with_metrics(metrics.sink())
        .with_evaluation_publisher({
            let agent = agent.clone();
            move |observation| {
                let agent = agent.clone();
                async move {
                    agent
                        .publish_evaluation_observation(observation)
                        .await
                        .map_err(Into::into)
                }
            }
        })
        .with_work_publisher({
            let agent = agent.clone();
            move |work| {
                let agent = agent.clone();
                async move {
                    if let Some(pending) = work.as_ref().and_then(|w| w.get("pending_request")) {
                        agent
                            .restore_pending_request(
                                pending["id"].as_str().context("work request lacks id")?,
                                "structured_input",
                                pending["prompt"]
                                    .as_str()
                                    .context("work request lacks prompt")?,
                                &serde_json::to_string(&pending["options"])?,
                            )
                            .await?;
                    }
                    agent.publish_work(work).await.map_err(Into::into)
                }
            }
        })
        .with_connection_authority(Arc::new(
            crate::connection::process_binding::ProcessConnection {
                service: self.connection.clone(),
                profile: launch.template.llm_connection.clone(),
                namespace: launch.namespace.clone(),
                role_mounts: role_generation.then(|| launch.template.llm_roles.clone()),
                evaluator: evaluator.clone(),
                guardian_profile: effective_core.guardian_profile,
                smart_evaluator_profile: effective_core.smart_evaluator_profile,
                allow_profile_switch,
                persist_profile_switch: launch.is_primary_root && allow_profile_switch,
                selected_profile: std::sync::Mutex::new(None),
            },
        ))
        .with_namespace_cwd(&launch.template.launch_context.cwd)
        .with_tool_process_context(pid.as_u64(), self.tool_runner.clone())
        .with_codemode_mcp_proposal_port(crate::mcpfs::binding::proposal_port(
            &launch.template.launch_context.mcp_mounts,
        ));
        if launch.is_primary_root
            && !launch.template.ephemeral_rollout
            && !launch.template.process.ephemeral_context
        {
            environment = environment.with_primary_boot(self.boot_id);
        }
        if role_generation {
            environment = environment.with_default_generation_role();
        }

        if launch.is_primary_root
            && let Some(deps) = self.service_activation.get()
        {
            environment = environment
                .with_service_activation_authority(deps.for_root(
                    launch.namespace.clone(),
                    launch.template.process.trust_posture,
                ))
                .with_package_control_authority(crate::runtime::package_control::for_root(
                    Arc::clone(&deps.packages),
                ));
        }
        if let Some(port) = self.workspace_isolation_port.get() {
            environment = environment.with_workspace_isolation_port(port.clone());
        }
        if let Some(selection) = &launch.template.input_shadow {
            let captured = evaluator.context("selected evaluator was not captured")?;
            environment = environment.with_shadow_evaluation(
                captured.root,
                captured.identity,
                selection.surface.clone(),
                30_000,
            )?;
        }
        let inbox = environment.mcp_inbox();
        let mut controller = spawn_with_namespace_environment(
            launch.template.process.clone(),
            environment,
            launch.template.host_capabilities.clone(),
            launch.template.generation_capabilities,
        )?;
        if launch.is_primary_root {
            *self
                .active_root_pid
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(pid.as_u64());
        }
        if launch.request.is_none() {
            self.root_runtime_handles
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pid.as_u64(), controller.handle.clone());
        }
        let startup = controller
            .wait_until_ready()
            .await
            .context("Agent Machine failed to start")?;
        let boot = self.boot_id;
        let mounts = Arc::downgrade(&self.host_mount);
        let recording = startup
            .rollout_id
            .clone()
            .filter(|_| startup.durability.durable && !launch.template.ephemeral_rollout);
        let replay = startup.resumed_from_rollout_id.is_some();
        let backend = startup.execution_backend.clone();
        let scope = project.as_ref().and_then(|p| p.fingerprint()).or_else(|| {
            launch
                .template
                .process
                .project_startup_context
                .as_ref()
                .map(|context| {
                    history_discovery::fingerprint_project_boundary(&context.store.project_key)
                })
        });
        if let Some(project) = project {
            project.publish(&agent, &startup, self.boot_id)?;
        }
        if let Some(goal) = launch.template.goal.take() {
            goal.bind(&agent, &self.host_mount, pid);
        }
        let effects = startup.effect_reader();
        let recovered_unknown = startup.recovered_unknown_effects;
        agent
            .bind_continuity(move || {
                let active = mounts.upgrade().and_then(|m| m.mount_observation(pid));
                serde_json::json!({
                    "boot_id": boot, "pid": pid.as_u64(), "recording": recording,
                    "mounts": active.map(|a| a.0), "namespace_generation": active.map(|a| a.1),
                    "recovered": replay, "recovered_unknown": recovered_unknown,
                    "backend": backend, "scope": scope, "effects": effects()
                })
            })
            .await;
        if launch.is_primary_root {
            let t = &launch.template;
            let rollout = startup
                .rollout_path
                .clone()
                .or_else(|| t.process.recovery_rollout_path.clone());
            if !t.ephemeral_rollout {
                crate::mcpfs::binding::attach(
                    &t.launch_context,
                    &t.process,
                    inbox,
                    &controller.handle,
                );
                if !t.no_resume_update {
                    root_recovery::publish(&t.process, startup.rollout_path.as_deref())?;
                }
                if let (Some(stores), Some(rollout_path)) =
                    (t.process.store_bindings.as_ref(), rollout.as_deref())
                {
                    let key = t
                        .process
                        .project_startup_context
                        .as_ref()
                        .map(|c| c.store.project_key.as_str());
                    let scope = self.resolve_active_project_scope(
                        Some(pid.as_u64()),
                        &t.process.namespace_cwd,
                        key,
                    );
                    let _ = history_discovery::record_rollout_project_index(
                        stores,
                        rollout_path,
                        &scope,
                    );
                }
            }
            use root_recovery::RootRolloutState;
            let state = match (
                startup.rollout_path,
                startup.rollout_id.as_ref(),
                t.process.recovery_rollout_path.as_ref(),
                startup.resumed_from_rollout_id,
            ) {
                (Some(path), Some(id), Some(source), Some(source_id))
                    if !t.ephemeral_rollout && startup.durability.durable =>
                {
                    RootRolloutState::Recovered {
                        pid: pid.as_u64(),
                        path,
                        id: id.clone(),
                        source_path: source.clone(),
                        source_id,
                    }
                }
                _ => rollout
                    .map(RootRolloutState::Durable)
                    .unwrap_or(RootRolloutState::NoDurableRollout),
            };
            *self
                .current_root_rollout
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = state;
        }
        let runtime_handle = controller.handle.clone();
        agent
            .set_retention_recorder(move |id, cause| {
                let handle = runtime_handle.clone();
                async move {
                    handle
                        .record_action_retention(&format!("/agent/{}", pid.as_u64()), &id, &cause)
                        .await
                        .map_err(|_| alan_ap::ErrorCode::Io)
                }
            })
            .await;
        self.process_templates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pid.as_u64(), launch.template.clone());
        if let Some(ready) = launch.ready.take() {
            let _ = ready.send(Ok(()));
        }

        let outcome = if let Some(request) = launch.request.as_ref() {
            let mut op = Op::Turn {
                parts: vec![ContentPart::text(request.initial_task.clone())],
                context: None,
            };
            if let Some(request_id) = request.resume.clone() {
                op = Op::Resume {
                    request_id,
                    content: resume_content(request),
                };
            }
            controller
                .handle
                .submission_tx
                .send(Submission::new(op))
                .await
                .context("submit initial child Agent Process turn")?;
            let mut result = wait_for_child_terminal(
                &root,
                pid,
                &controller,
                request.spawn.launch.timeout_secs.map(Duration::from_secs),
            )
            .await?;
            result.rollout_id = startup
                .rollout_id
                .as_deref()
                .map(uuid::Uuid::parse_str)
                .transpose()
                .context("invalid child recorder identity")?;
            let exit_code = match result.status {
                AgentExecutableStatus::Completed => 0,
                AgentExecutableStatus::Paused | AgentExecutableStatus::Failed => 1,
            };
            ProcessOutcome::exited(
                exit_code,
                result
                    .to_process_output_record()
                    .context("serialize Agent Executable result")?,
            )
        } else {
            let exit_code = wait_for_root_stop(
                launch
                    .stop
                    .take()
                    .context("Root Agent stop channel is absent")?,
                &controller,
            )
            .await;
            ProcessOutcome::exited(exit_code, Vec::new())
        };
        let shutdown = controller.shutdown().await;
        if outcome.exit_code == 0 {
            shutdown?;
        }
        Ok(outcome)
    }

    pub(crate) async fn release_process(&self, pid: Pid) -> Result<()> {
        let runtime_handle = self
            .root_runtime_handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&pid.as_u64())
            .cloned();
        let recorder_result = if let Some(runtime_handle) = runtime_handle {
            let result = runtime_handle
                .finish_after_exit()
                .await
                .context("finish Root rollout recorder before releasing Process")
                .map_err(|error| {
                    tracing::warn!(pid = pid.as_u64(), %error, "Failed to finish Root rollout recorder");
                    error
                });
            if result.is_ok() {
                self.root_runtime_handles
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&pid.as_u64());
            }
            result
        } else {
            Ok(())
        };
        self.process_templates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pid.as_u64());
        self.pending_roots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pid.as_u64());
        self.session_stops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pid.as_u64());
        self.agent_root
            .unbind_process(&pid.as_u64().to_string())
            .await;
        self.host_mount.unregister_process(pid);
        self.connection.release_process(pid.as_u64());
        self.tool_runner.unregister_process(pid.as_u64());
        recorder_result
    }

    fn register_tool_execution_binding(
        &self,
        pid: Pid,
        launch_context: &ProcessLaunchContext,
        scratch_dir: Option<PathBuf>,
    ) -> Result<()> {
        let scratch_dir = scratch_dir.unwrap_or_default();
        let mut binding = alan_agent_engine::tools::ToolExecutionBinding::awaiting_host_projection(
            Path::new(&launch_context.cwd).to_path_buf(),
            scratch_dir,
        )
        .with_workspace_isolation(self.workspace_isolation_port.get().cloned())
        .with_optional_secret_resolver(launch_context.tool_secret_resolver.clone());
        binding.isolation = launch_context.isolation;
        let raw_pid = pid.as_u64();
        let binding = self.host_mount.reconcile(raw_pid, binding)?;
        self.tool_runner.register_process_binding(raw_pid, binding);
        bind_read_only_port(&self.tool_runner, raw_pid, &launch_context.mcp_mounts);
        if !launch_context.packaged_tools.is_empty() {
            self.tool_runner
                .register_process_tools(raw_pid, launch_context.packaged_tools.clone())?;
        }
        Ok(())
    }
}

fn next_agent_fid() -> Fid {
    Fid::fresh()
}

#[cfg(test)]
mod tests;
