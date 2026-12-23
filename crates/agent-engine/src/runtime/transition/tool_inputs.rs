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
