//! Child Process template derivation from a parent Agent Process.

use std::{path::PathBuf, sync::Arc};

use alan_agent_engine::{
    AGENT_DEFINITION_FD, AgentExecutableRequest, MEMORY_STORE_FD, SpawnHandle, SpawnMountAccess,
    SpawnTarget,
};
use alan_kernel::ProcessInvocation;
use anyhow::{Context, Result, ensure};

use super::RootAgentTemplate;
use super::helpers::{resolve_child_connection, validate_child_memory_mount};
use crate::runtime::validate_package_reference_mounts;

pub(super) fn child_template(
    parent: &RootAgentTemplate,
    invocation: &ProcessInvocation,
    request: &AgentExecutableRequest,
) -> Result<RootAgentTemplate> {
    let spec = &request.spawn;
    let budget = &parent.task_budget_binding;
    let root_spawn = parent
        .process
        .agent_config
        .runtime_config
        .ad_hoc_subagent_spawn_enabled;
    ensure!(!budget.is_worker(), "Workers cannot launch Agent Processes");
    let task_budget_binding = if budget.coordinator().is_some() {
        ensure!(
            matches!(spec.target, SpawnTarget::AdHocSubagent { .. })
                && request.async_workstream_lease.is_none()
                && request.workstream_name.is_none()
                && spec.runtime_overrides.read_only
                && invocation.exec.link_parent,
            "coordinators can only delegate linked foreground read-only Workers"
        );
        budget.child_for_worker(&serde_json::to_vec(&invocation.exec)?)?
    } else if let Some(lease_id) = request.async_workstream_lease.as_deref() {
        ensure!(
            root_spawn,
            "only Root Agent Process may launch async workstreams"
        );
        let child = budget.child_for_async_workstream(lease_id)?;
        if let Some(stream) = child.coordinator() {
            ensure!(
                request.workstream_name.as_deref() == Some(stream)
                    && matches!(spec.target, SpawnTarget::AdHocSubagent { .. })
                    && invocation.exec.link_parent,
                "coordinator requires a linked launch of the admitted Workstream"
            );
        }
        child
    } else {
        ensure!(
            root_spawn || !matches!(spec.target, SpawnTarget::AdHocSubagent { .. }),
            "ad-hoc child launch requires Root or an authorized coordinator"
        );
        budget.child()?
    };
    ensure!(
        !spec.runtime_overrides.read_only
            || spec
                .host_mounts
                .iter()
                .all(|mount| mount.access == SpawnMountAccess::ReadOnly),
        "read-only child Agent Process cannot request read_write Host Mounts"
    );
    ensure!(
        invocation
            .exec
            .descriptors
            .keys()
            .all(|descriptor| matches!(*descriptor, AGENT_DEFINITION_FD | MEMORY_STORE_FD)),
        "child Agent Process contains an unsupported descriptor"
    );
    let definition_path = invocation.exec.descriptors.get(&AGENT_DEFINITION_FD);
    let definition = match &spec.target {
        SpawnTarget::DefinitionDescriptor { descriptor } => {
            let definition_path = definition_path
                .context("child Agent Process has no Agent Definition descriptor")?;
            let definition = parent
                .launch_context
                .descriptor(descriptor)
                .cloned()
                .with_context(|| format!("parent Process has no `{descriptor}` descriptor"))?;
            ensure!(
                definition.path == *definition_path,
                "child Agent Definition descriptor does not match SpawnSpec target"
            );
            Some(definition)
        }
        target @ SpawnTarget::PackageChildAgent { .. } => {
            let definition_path = definition_path
                .context("child Agent Process has no Agent Definition descriptor")?;
            let export = parent
                .process
                .agent_definition
                .capability_view
                .refresh()
                .resolve_child_agent_export(target)
                .cloned()
                .with_context(|| {
                    format!("Unknown package child Agent Executable target: {target:?}")
                })?;
            let file_tree = export
                .file_tree
                .context("package child Agent Executable has no immutable descriptor")?;
            let definition = alan_agent_engine::ProcessDescriptor::with_file_tree(
                export.root_dir.to_string_lossy(),
                file_tree,
            )?;
            ensure!(
                definition.path == *definition_path,
                "child Agent Definition descriptor does not match SpawnSpec target"
            );
            Some(definition)
        }
        SpawnTarget::AdHocSubagent { .. } => match definition_path {
            Some(definition_path) => {
                let definition = parent
                    .launch_context
                    .descriptor(alan_agent_engine::AGENT_DEFINITION_DESCRIPTOR)
                    .cloned()
                    .context("parent Process has no Agent Definition descriptor")?;
                ensure!(
                    definition.path == *definition_path,
                    "child Agent Definition descriptor does not match SpawnSpec target"
                );
                Some(definition)
            }
            None => None,
        },
    };

    let mut launch_context = parent.launch_context.child();
    // Package-supplied Agents may use mediated files. Never grant a native
    // execution path for their builds or binaries.
    launch_context.isolation = if matches!(spec.target, SpawnTarget::PackageChildAgent { .. }) {
        Some(alan_agent_engine::ExecutionIsolation::Microvm)
    } else {
        launch_context
            .isolation
            .max(spec.runtime_overrides.isolation)
    };
    launch_context.namespace = invocation.namespace.clone();
    launch_context.credentials = invocation.credentials.clone();
    launch_context.cwd = spec
        .launch
        .cwd
        .as_ref()
        .map(|path| path.to_string_lossy().to_string())
        .unwrap_or_else(|| "/".to_string());
    launch_context.descriptors.clear();
    if let Some(definition) = definition {
        launch_context.descriptors.insert(
            alan_agent_engine::AGENT_DEFINITION_DESCRIPTOR.to_string(),
            definition,
        );
    }
    let memory_path = invocation.exec.descriptors.get(&MEMORY_STORE_FD);
    let parent_memory = parent
        .launch_context
        .descriptor(alan_agent_engine::MEMORY_STORE_DESCRIPTOR);
    validate_child_memory_mount(
        &invocation.namespace,
        spec.has_handle(SpawnHandle::Memory),
        parent_memory.map(|memory| memory.path.as_str()),
    )?;
    if spec.has_handle(SpawnHandle::Memory) {
        let memory_path =
            memory_path.context("child Agent Process has no Memory Store descriptor")?;
        let memory = parent_memory
            .cloned()
            .context("parent Process has no Memory Store descriptor")?;
        ensure!(
            memory.path == *memory_path,
            "child Memory Store descriptor does not match the parent descriptor"
        );
        launch_context.descriptors.insert(
            alan_agent_engine::MEMORY_STORE_DESCRIPTOR.to_string(),
            memory,
        );
    } else {
        ensure!(
            memory_path.is_none(),
            "child Agent Process passed a Memory Store descriptor without the Memory handle"
        );
    }
    launch_context.package_references.retain(|reference| {
        !invocation
            .namespace
            .union_at(&reference.namespace_path)
            .is_empty()
    });
    validate_package_reference_mounts(&launch_context)?;

    let mut process = parent.process.child_for_spawn(request);
    process.agent_definition = alan_agent_engine::ResolvedAgentDefinition::from_process_inputs(
        launch_context.descriptor(alan_agent_engine::AGENT_DEFINITION_DESCRIPTOR),
        &launch_context.package_references,
        &process.agent_config.core_config.resolved_skill_overrides(),
        alan_agent_engine::ConfigSourceKind::Default,
    )?;
    process.namespace_cwd = PathBuf::from(&launch_context.cwd);
    process.memory_store_bound = launch_context
        .descriptor(alan_agent_engine::MEMORY_STORE_DESCRIPTOR)
        .is_some();
    let effective = alan_agent_engine::runtime::effective_core_config_for_runtime(&process)?;
    let llm_connection = resolve_child_connection(
        &parent.llm_connection,
        effective.connection_profile.as_deref(),
    )?;
    let tools = invocation
        .namespace
        .describe()
        .into_iter()
        .filter_map(|(path, _)| path.strip_prefix("/bin/").map(str::to_string))
        .filter(|name| name != "alan-agent" && name != "q")
        .collect::<Vec<_>>();
    Ok(RootAgentTemplate {
        goal: super::artifacts::GoalBinding::from_parent(parent, request),
        project: None,
        task_budget_binding,
        process,
        resume_persisted_rollout: false,
        resume_rollout_id: None,
        ephemeral_rollout: false,
        no_resume_update: false,
        input_shadow: None,
        launch_context,
        host_capabilities: alan_agent_engine::skills::build_skill_host_capabilities(
            tools,
            !matches!(spec.target, SpawnTarget::AdHocSubagent { .. })
                && !spec.runtime_overrides.read_only,
        ),
        generation_capabilities: alan_agent_engine::provider_capabilities_for_config(&effective),
        llm_connection,
        llm_roles: Arc::new(std::sync::Mutex::new(
            parent
                .llm_roles
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .narrow(&invocation.namespace),
        )),
        allow_profile_switch: false,
        pin_llm_connection: parent.pin_llm_connection,
    })
}
