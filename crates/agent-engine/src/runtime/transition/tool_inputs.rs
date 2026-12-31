use super::RuntimeLoopState;
pub(in crate::runtime) fn tool_resolution_runtime(
    state: &mut RuntimeLoopState,
) -> crate::runtime::tool_resolution::ToolResolutionRuntime<'_> {
    let tool_execution = state.tool_execution();
    crate::runtime::tool_resolution::ToolResolutionRuntime::new(&mut state.machine, tool_execution)
}

pub(in crate::runtime) fn tool_authorization_runtime(
    state: &mut RuntimeLoopState,
) -> crate::runtime::tool_authorization::ToolAuthorizationRuntime<'_> {
    let generation = state.namespace_generation();
    let agent_files = state.agent_files();
    let authority = state.tool_authorization();
    let llm_request_timeout_secs = state.runtime_config.llm_request_timeout_secs;
    crate::runtime::tool_authorization::ToolAuthorizationRuntime::new(
        &mut state.machine,
        &state.runtime_config.policy_engine,
        &state.runtime_config.governance,
        generation,
        agent_files,
        llm_request_timeout_secs,
    )
    .with_trust_posture(state.runtime_config.trust_posture)
    .with_guardian_profile(state.runtime_config.guardian_profile.as_deref())
    .with_smart_evaluator_profile(state.runtime_config.smart_evaluator_profile.as_deref())
    .with_guardian_config(state.runtime_config.guardian.clone())
    .with_tool_policy_hook(state.runtime_config.tool_policy_hook.clone())
    .with_authority(authority)
}

pub(in crate::runtime) fn tool_execution_runtime(
    state: &mut RuntimeLoopState,
) -> crate::runtime::tool_execution::ToolExecutionRuntime<'_> {
    let agent_files = state.agent_files();
    let host_mount_requests = state.environment.host_mount_requests();
    let tool_execution = state.tool_execution();
    let process_path = state.process_path();
    let async_workstreams = state.environment.async_workstreams().clone();
    crate::runtime::tool_execution::ToolExecutionRuntime::new(
        &mut state.machine,
        agent_files,
        host_mount_requests,
        tool_execution,
        process_path,
    )
    .with_async_workstreams(async_workstreams)
}

pub(super) fn submission_runtime(
    state: &mut RuntimeLoopState,
) -> crate::runtime::submission_handlers::SubmissionRuntime<'_> {
    let smart = state.runtime_config.trust_posture == crate::policy::TrustPosture::ConfinedSmart;
    let agent_files = state.environment.agent_files();
    let host_mount_requests = state.environment.host_mount_requests();
    let service_activation = state.environment.service_activation().cloned();
    let package_control = state.environment.package_control().cloned();
    let mcp_inbox = state.environment.mcp_inbox();
    crate::runtime::submission_handlers::SubmissionRuntime::new(
        &mut state.machine,
        agent_files,
        host_mount_requests,
    )
    .with_service_activation(service_activation)
    .with_package_control(package_control)
    .with_mcp_inbox(mcp_inbox)
    .with_smart_auto_extensions(smart)
}

pub(super) async fn finish_loop_guard_end_turn<E, F>(
    state: &mut RuntimeLoopState,
    msg: String,
    emit: &mut E,
) -> anyhow::Result<crate::runtime::tool_batch::ToolBatchOrchestratorOutcome>
where
    E: FnMut(alan_agent_protocol::Event) -> F,
    F: std::future::Future<Output = ()>,
{
    crate::runtime::ui_surfaces::error_notice(&state.agent_files(), &msg).await?;
    emit(alan_agent_protocol::Event::Error {
        message: msg.clone(),
        recoverable: true,
    })
    .await;
    emit(alan_agent_protocol::Event::TextDelta {
        chunk: msg,
        is_final: true,
    })
    .await;
    let memory_dir = state
        .runtime_config
        .writable_memory_dir(&state.core_config.memory);
    let process_path = state.process_path();
    crate::runtime::memory_surfaces::refresh_active_turn_memory_surfaces_best_effort(
        &state.machine,
        memory_dir,
        &process_path,
        "tool-loop-guard-ended-turn",
    )
    .await;
    emit(alan_agent_protocol::Event::TurnCompleted {
        summary: Some("Tool loop stopped by loop guard".to_string()),
    })
    .await;
    Ok(
        crate::runtime::tool_batch::ToolBatchOrchestratorOutcome::EndTurn {
            surfaces_refreshed: true,
        },
    )
}
