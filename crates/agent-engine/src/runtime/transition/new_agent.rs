//! One explicit creation or continuation is one governed tool call.
//! Never ask a model to reinterpret the selection or retry the dispatch.
use super::*;
use crate::runtime::project_workstreams::ForkSource;
use alan_agent_protocol::{
    ContentPart, InputIntent, InputMode, NewAgentRequest, ResumeWorkRequest,
};
use anyhow::{Context, ensure};

enum Selection {
    New {
        role: String,
    },
    Resume {
        checkpoint: String,
        fork_title: Option<String>,
        tape: bool,
    },
}

struct Dispatch {
    id: uuid::Uuid,
    boot: uuid::Uuid,
    pid: u64,
    project: String,
    stream: String,
    task: String,
    selection: Selection,
}

impl Dispatch {
    fn decode(data: &serde_json::Value) -> Result<Option<Self>> {
        if let Some(value) = data.get("new_agent_v1") {
            let r: NewAgentRequest = serde_json::from_value(value.clone())?;
            r.validate().map_err(anyhow::Error::msg)?;
            return Ok(Some(Self {
                id: r.id,
                boot: r.boot_id,
                pid: r.root_pid,
                project: r.project_key,
                stream: format!("agent-{}", r.id.simple()),
                task: r.task,
                selection: Selection::New { role: r.role },
            }));
        }
        let tape = data.get("branch_work_v2").is_some();
        if let Some(value) = data
            .get("resume_work_v1")
            .or_else(|| data.get("branch_work_v2"))
        {
            let r: ResumeWorkRequest = serde_json::from_value(value.clone())?;
            ensure!(tape == (r.version == 2), "Continuation operation mismatch");
            r.validate().map_err(anyhow::Error::msg)?;
            return Ok(Some(Self {
                id: r.id,
                boot: r.boot_id,
                pid: r.root_pid,
                project: r.project_key,
                stream: r.stream_name,
                task: r.task,
                selection: Selection::Resume {
                    checkpoint: r.checkpoint_sha256,
                    fork_title: r.fork_title,
                    tape,
                },
            }));
        }
        Ok(None)
    }
}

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
    let Some(Dispatch {
        id,
        boot,
        pid,
        project,
        stream,
        task,
        selection,
    }) = Dispatch::decode(data)?
    else {
        return Ok(false);
    };
    ensure!(
        submission.intent == InputIntent::ForceAgent
            && *mode == InputMode::FollowUp
            && data.as_object().is_some_and(|o| o.len() == 1)
            && id.to_string() == submission.id,
        "Delegation requires an explicit request"
    );
    ensure!(
        state.environment.primary_boot == Some(boot)
            && state.agent_path() == format!("/agent/{}", pid)
            && state.runtime_config.ad_hoc_subagent_spawn_enabled,
        "Delegation target is no longer the requested Root"
    );
    ensure!(
        !state.machine.has_pending_interaction() && !cancel.is_cancelled(),
        "Delegation cannot replace a wait or cancelled input"
    );
    let startup = state
        .runtime_config
        .project_startup_context
        .as_ref()
        .context("unbound Root")?;
    let store = startup.store.clone();
    ensure!(store.project_key == project, "project changed");
    let name = stream.clone();
    let (role, source, binding) = tokio::task::spawn_blocking(move || -> Result<_> {
        let binding = crate::load_project_binding(&store.projects_root, &store.project_key)?
            .context("project unbound")?;
        ensure!(
            binding.grant_ref == store.grant_ref
                && binding.version == crate::runtime::PROJECT_BINDING_VERSION,
            "project changed"
        );
        let row = crate::load_workstream_record(&store.projects_root, &store.project_key, &name)?;
        match selection {
            Selection::New { role } => {
                ensure!(row.is_none(), "creation identity already has a Workstream");
                Ok((role, None, binding))
            }
            Selection::Resume {
                checkpoint,
                fork_title,
                tape,
            } => {
                let row = row.context("missing Workstream")?;
                let role = row
                    .display_name
                    .as_deref()
                    .unwrap_or(&name)
                    .chars()
                    .take(120)
                    .collect();
                Ok((role, Some((row, checkpoint, fork_title, tape)), binding))
            }
        }
    })
    .await??;
    ensure!(
        binding.canonical_root_path == startup.canonical_root_path,
        "project root changed"
    );
    let mut args = serde_json::json!({"role":role,"task":task,"background":true,
        "read_only":true,"write_mode":"read_only","stream_name":stream});
    let (action, role) = if let Some((row, checkpoint, title, tape)) = source {
        args["persistence"] = "persistent".into();
        if let Some(title) = title {
            // Only the explicit Root request reads the source. Budget approval
            // replays the same call with its quoted text, never a fresh read.
            let link = ForkSource {
                stream_name: stream,
                checkpoint_sha256: checkpoint,
                tape,
            };
            let (_, dir) = state.runtime_config.delegated_workstream_refs();
            if tape {
                link.tape_path(dir.as_deref(), &row)?;
            } else {
                args["fork_result"] = link.context(&project, dir.as_deref(), &row).await?.into();
            }
            args["fork_from"] = serde_json::to_value(link)?;
            args["stream_name"] = format!("fork-{}", id.simple()).into();
            args["role"] = title.clone().into();
            args["scope"] = title.clone().into();
            args["create_only"] = true.into();
            (
                if tape {
                    "Fork Tape"
                } else {
                    "Start from result"
                },
                title,
            )
        } else {
            args["expected_checkpoint_sha256"] = checkpoint.into();
            ("Resume", role)
        }
    } else {
        args["create_only"] = true.into();
        args["persistence"] = "one_off".into();
        args["scope"] = role.clone().into();
        ("New Agent", role)
    };
    let mut call = NormalizedToolCall {
        id: submission.id.clone(),
        name: "spawn_subagent".into(),
        arguments: args,
    };
    if let Some(mount) = state.tool_execution().read_only_project_mount(&binding)? {
        call.arguments["cwd"] = serde_json::json!(mount.target);
        call.arguments["host_mounts"] = serde_json::json!([mount]);
    }
    let files = state.agent_files();
    let writer = files.begin_tape_generation().await?;
    let body = format!("{action} · {role}\n{task}");
    let recorded = writer
        .append_input_record(
            &body,
            Some(&submission.id),
            &[],
            Some(submission.intent),
            submission.input_source,
        )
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
        None,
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
        anyhow::bail!("Delegation interrupted");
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
    let receipt = payload.context("Delegation dispatch unconfirmed")?;
    ensure!(
        receipt["child_run_id"].is_string()
            && receipt["child_pid"]
                .as_str()
                .and_then(|pid| pid.parse::<u64>().ok())
                .is_some_and(|pid| pid > 0),
        "Delegation dispatch refused or unconfirmed"
    );
    crate::runtime::ui_surfaces::turn_completed(&files, false).await?;
    emit(Event::TurnCompleted { summary: None }).await;
    Ok(true)
}
