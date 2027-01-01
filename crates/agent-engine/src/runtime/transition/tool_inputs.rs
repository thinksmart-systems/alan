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
    let projection_adapter = state
        .tool_execution()
        .execution_binding()
        .and_then(|binding| binding.adapter());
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
    .with_projection_adapter(projection_adapter)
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

pub(in crate::runtime) fn compaction_runtime(
    state: &mut RuntimeLoopState,
) -> crate::runtime::compaction::CompactionRuntime<'_> {
    let generation = state.namespace_generation();
    let agent_files = state.agent_files();
    let process_path = state.process_path();
    let (provider, model) = state.active_provider_and_model();
    let settings = crate::runtime::compaction::CompactionSettings::new(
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
    let memory = crate::runtime::compaction::CompactionMemory::new(
        state.core_config.memory.enabled,
        state
            .runtime_config
            .writable_memory_dir(&state.core_config.memory)
            .map(ToOwned::to_owned),
        process_path,
    );
    crate::runtime::compaction::CompactionRuntime::new(
        &mut state.machine,
        generation,
        agent_files,
        settings,
        memory,
    )
}

pub(in crate::runtime) fn service_activation_runtime(
    state: &mut RuntimeLoopState,
) -> Option<crate::runtime::service_activation_tool::ServiceActivationRuntime<'_>> {
    let authority = state.environment.service_activation().cloned()?;
    let agent_files = state.agent_files();
    Some(
        crate::runtime::service_activation_tool::ServiceActivationRuntime::new(
            &mut state.machine,
            agent_files,
            authority,
        ),
    )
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
