//! An explicit New Agent is one governed tool call. Never ask a model to
//! interpret the creation request, retry a dispatch or infer a child PID.
use super::*;
use alan_agent_protocol::{ContentPart, InputIntent, InputMode, NewAgentRequest};
use anyhow::{Context, ensure};

pub(super) async fn handle<E, F>(
    state: &mut RuntimeLoopState,
    submission: &Submission,
    emit: &mut E,
    cancel: &CancellationToken,
) -> Result<bool>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    let Op::Input { parts, mode } = &submission.op else {
        return Ok(false);
    };
    let [ContentPart::Structured { data }] = parts.as_slice() else {
        return Ok(false);
    };
    let Some(value) = data.get("new_agent_v1") else {
        return Ok(false);
    };
    let req: NewAgentRequest = serde_json::from_value(value.clone())?;
    req.validate().map_err(anyhow::Error::msg)?;
    ensure!(
        submission.intent == InputIntent::ForceAgent
            && *mode == InputMode::FollowUp
            && data.as_object().is_some_and(|o| o.len() == 1)
            && req.id.to_string() == submission.id,
        "New Agent requires an explicit creation request"
    );
    ensure!(
        state.environment.primary_boot == Some(req.boot_id)
            && state.agent_path() == format!("/agent/{}", req.root_pid)
            && state.runtime_config.ad_hoc_subagent_spawn_enabled,
        "New Agent target is no longer the requested Root"
    );
    ensure!(
        !state.machine.has_pending_interaction() && !cancel.is_cancelled(),
        "New Agent cannot replace a wait or cancelled input"
    );
    let startup = state
        .runtime_config
        .project_startup_context
        .as_ref()
        .context("unbound Root")?;
    let store = startup.store.clone();
    ensure!(store.project_key == req.project_key, "project changed");
    let stream = format!("agent-{}", req.id.simple());
    let name = stream.clone();
    let binding = tokio::task::spawn_blocking(move || -> Result<_> {
        let binding = crate::load_project_binding(&store.projects_root, &store.project_key)?
            .context("project unbound")?;
        ensure!(
            binding.grant_ref == store.grant_ref
                && binding.version == crate::runtime::PROJECT_BINDING_VERSION,
            "project changed"
        );
        ensure!(
            crate::load_workstream_record(&store.projects_root, &store.project_key, &name)?
                .is_none(),
            "creation identity already has a Workstream"
        );
        Ok(binding)
    })
    .await??;
    ensure!(
        binding.canonical_root_path == startup.canonical_root_path,
        "project root changed"
    );
    let mut call = NormalizedToolCall {
        id: submission.id.clone(),
        name: "spawn_subagent".into(),
        arguments: serde_json::json!({"role":req.role,"task":req.task,"background":true,
            "read_only":true,"write_mode":"read_only","create_only":true,"stream_name":stream,"persistence":"one_off","scope":req.role}),
    };
    if let Some(mount) = state.tool_execution().read_only_project_mount(&binding)? {
        call.arguments["cwd"] = serde_json::json!(mount.target);
        call.arguments["host_mounts"] = serde_json::json!([mount]);
    }
    let files = state.agent_files();
    let writer = files.begin_tape_generation().await?;
    let body = format!("New Agent · {}\n{}", req.role, req.task);
    let recorded = writer
        .append_input_record(&body, &submission.id, submission.intent)
        .await;
    let close = writer.finish().await;
    recorded.and(close)?;
    crate::runtime::ui_surfaces::turn_started(&files).await?;
    state
        .machine
        .add_user_message_parts(vec![ContentPart::text(body)]);
    state
        .machine
        .add_assistant_message_with_tool_calls_and_reasoning(
            "",
            vec![crate::tape::ToolRequest {
                id: call.id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            }],
            None,
            None,
            &[],
        );
    state.machine.set_turn_activity(TurnActivityState::Running);
    let result = super::orchestrate_tool_call(
        &mut ToolLoopGuard::new(None, 1),
        state,
        &call,
        ToolOrchestratorInputs {
            explicit_command: false,
            cancel,
            steering_broker: None,
        },
        false,
        false,
        emit,
    )
    .await;
    if matches!(result, Ok(ToolOrchestratorOutcome::PauseTurn)) {
        explicit_command::retain_pending_tool_batch(state, std::slice::from_ref(&call));
        state.machine.set_turn_activity(TurnActivityState::Paused);
        return Ok(true);
    }
    // A placeholder would make the budget handler treat the call as
    // finished and drop it from the continuation.
    if let Err(error) = &result
        && let Some(exhausted) =
            error.downcast_ref::<crate::agent_machine::task_budget::Exhausted>()
    {
        if crate::runtime::task_budget::pause_tool_batch(
            state,
            exhausted,
            std::slice::from_ref(&call),
            false,
            emit,
        )
        .await?
        {
            state.machine.set_turn_activity(TurnActivityState::Paused);
            return Ok(true);
        }
        // Cancellation already recorded a terminal tool result.
        state.machine.set_turn_activity(TurnActivityState::Idle);
        anyhow::bail!("New Agent interrupted");
    }
    state.machine.set_turn_activity(TurnActivityState::Idle);
    let payload = state.machine.tool_payload_by_call_id(&call.id);
    if payload.is_none() {
        state.machine.add_tool_message(
            &call.id,
            &call.name,
            serde_json::json!({"status":"unknown","success":false}),
        );
    }
    result?;
    let receipt = payload.context("New Agent dispatch unconfirmed")?;
    ensure!(
        receipt["child_run_id"].is_string()
            && receipt["child_pid"]
                .as_str()
                .and_then(|pid| pid.parse::<u64>().ok())
                .is_some_and(|pid| pid > 0),
        "New Agent dispatch refused or unconfirmed"
    );
    crate::runtime::ui_surfaces::turn_completed(&files, false).await?;
    emit(Event::TurnCompleted { summary: None }).await;
    Ok(true)
}
