//! Agent Runtime - Core execution engine.

use super::controller::RuntimeController;
use super::launch_config::AgentProcessConfig;
use super::transition::{
    DeferredRuntimeActionExit, NamespaceAgentFiles, TransitionCompletion,
    accepts_inband_submissions, advance_accepted_submission,
    run_deferred_runtime_action_with_cancel,
};
use super::turn_input::{
    NAMESPACE_PENDING_RESPONSE_POLL_INTERVAL, TurnInputBroker, namespace_pending_resume_submission,
};
use super::{NamespaceRuntimeEnvironment, transition::RuntimeLoopState};
use crate::agent_machine::{
    AgentMachine,
    input_queue::{MachineInputQueue, QueuedRuntimeItem},
};
use alan_agent_protocol::Submission;
use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

#[path = "engine_control_plane.rs"]
mod control_plane;
#[path = "engine_directory_controls.rs"]
mod directory_controls;
#[path = "engine_model_controls.rs"]
mod model_controls;
#[path = "engine_model_status.rs"]
mod model_status;
#[path = "engine_queue_controls.rs"]
mod queue_controls;
#[path = "engine_session_controls.rs"]
mod session_controls;
use super::controller::RuntimeStartupMetadata;
use control_plane::{AgentMachineLaunchContext, initialize_agent_machine};
use queue_controls::{push_submission_ahead_of_deferred, should_requeue_deferred_action};

#[path = "engine_monitor.rs"]
mod monitor;

async fn read_pending_namespace_resume_submission(
    state: &RuntimeLoopState,
) -> Option<Result<Submission>> {
    if !state.machine.has_pending_interaction() {
        return None;
    }

    let agent_files = state.agent_files();
    let host_mount_requests = state.environment.host_mount_requests();
    match namespace_pending_resume_submission(&state.machine, &agent_files, &host_mount_requests)
        .await
    {
        Ok(Some(submission)) => Some(Ok(submission)),
        Ok(None) => None,
        Err(err) => Some(Err(err)),
    }
}

async fn read_pending_namespace_event(
    namespace: &NamespaceAgentFiles,
) -> Option<Result<super::transition::RuntimeControlEvent>> {
    match namespace.read_next_runtime_event().await {
        Ok(Some(event)) => Some(Ok(event)),
        Ok(None) => None,
        Err(err) => Some(Err(err)),
    }
}

#[cfg(test)]
pub(crate) use tests::admit_test_input;

struct RuntimeSubmissionQueues {
    /// Shared handle to the Agent Machine's ordinary queue.
    outer_queue: Arc<Mutex<MachineInputQueue>>,
    /// The broker that queues in-turn submissions.
    active_turn_broker: TurnInputBroker,
    recorder: Option<crate::rollout::RolloutRecorder>,
    environment: Option<NamespaceRuntimeEnvironment>,
    deferred_model: Option<alan_agent_protocol::UiModelBinding>,
    budget_wait_model: Option<alan_agent_protocol::UiModelBinding>,
    pending_directory_actions: VecDeque<(String, super::transition::PendingActionPublication)>,
    completed_directory_ids: HashSet<String>,
    directory_publication_retry: std::time::Instant,
    model_process_path: String,
    model_status: tokio::sync::Mutex<alan_agent_protocol::UiModelSnapshot>,
    ctl_correlations: HashMap<String, VecDeque<super::transition::CtlCorrelation>>,
}

impl Default for RuntimeSubmissionQueues {
    fn default() -> Self {
        Self::new(Default::default())
    }
}

impl RuntimeSubmissionQueues {
    fn new(outer_queue: Arc<Mutex<MachineInputQueue>>) -> Self {
        Self {
            active_turn_broker: TurnInputBroker::from_queue(outer_queue.clone()),
            outer_queue,
            recorder: None,
            environment: None,
            deferred_model: None,
            budget_wait_model: None,
            pending_directory_actions: VecDeque::new(),
            completed_directory_ids: HashSet::new(),
            directory_publication_retry: std::time::Instant::now(),
            model_process_path: String::new(),
            model_status: Default::default(),
            ctl_correlations: HashMap::new(),
        }
    }

    fn pop_outer(&mut self) -> Option<QueuedRuntimeItem> {
        let mut queue = self
            .outer_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if queue.paused {
            // Boundary recovery controls queued during deferred housekeeping must
            // still execute even while ordinary work is paused.
            let idx = queue.pending.iter().position(|item| {
                matches!(
                    item,
                    QueuedRuntimeItem::Submission(sub)
                        if matches!(
                            sub.op,
                            alan_agent_protocol::Op::ContinueQueue
                                | alan_agent_protocol::Op::DiscardQueue
                                | alan_agent_protocol::Op::ResetContextTaint
                                | alan_agent_protocol::Op::ResetSession
                                | alan_agent_protocol::Op::SelectProjectDirectory { .. }
                                | alan_agent_protocol::Op::SetTrustPosture { .. }
                        )
                )
            })?;
            return queue.pending.remove(idx);
        }
        if !self.pending_directory_actions.is_empty() {
            None
        } else {
            queue.pending.pop_front()
        }
    }

    fn pop_outer_deferred(&mut self) -> Option<QueuedRuntimeItem> {
        let mut queue = self
            .outer_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let deferred_index = queue
            .pending
            .iter()
            .position(|item| matches!(item, QueuedRuntimeItem::Deferred(_)))?;
        queue.pending.remove(deferred_index)
    }

    fn push_outer_submission(&mut self, submission: Submission) {
        push_submission_ahead_of_deferred(
            &mut self
                .outer_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .pending,
            submission,
        );
    }
}

fn best_effort_durability_warning(err: &anyhow::Error) -> String {
    format!("AgentMachine is running without persistent recorder; using in-memory mode: {err}")
}

/// Start Agent Execution Engine over an already-assembled Process namespace.
///
/// This entry point does not create Kernel, `/proc`, `/srv`, AgentFS, or system
/// services. Alan OS Host owns those and supplies the complete environment.
pub fn spawn_with_namespace_environment(
    config: AgentProcessConfig,
    namespace: super::NamespaceRuntimeEnvironment,
    host_capabilities: crate::skills::SkillHostCapabilities,
    generation_capabilities: crate::llm::ProviderCapabilities,
) -> Result<RuntimeController> {
    spawn_with_prepared_runtime_environment(
        config,
        namespace,
        host_capabilities,
        generation_capabilities,
    )
}

fn spawn_with_prepared_runtime_environment(
    config: AgentProcessConfig,
    environment: NamespaceRuntimeEnvironment,
    host_capabilities: crate::skills::SkillHostCapabilities,
    _generation_capabilities: crate::llm::ProviderCapabilities,
) -> Result<RuntimeController> {
    let operation_cleanup = environment.operation_cleanup.clone();
    let async_workstreams = environment.async_workstreams().clone();
    let (sub_tx, mut sub_rx) = mpsc::channel::<Submission>(32);
    let (shutdown_tx, mut shutdown_rx) = mpsc::channel::<()>(1);
    let (ready_tx, ready_rx) =
        oneshot::channel::<std::result::Result<RuntimeStartupMetadata, String>>();

    let resolved_launch = config.resolve_runtime_launch()?;
    let resolved_agent_definition = resolved_launch.agent_definition;
    let core_config = resolved_launch.core_config;
    let mut runtime_config = resolved_launch.runtime_config;
    runtime_config.policy_engine =
        if let Some(tree) = resolved_agent_definition.descriptor_tree.as_ref() {
            crate::policy::PolicyEngine::load_for_governance_from_file_tree(
                tree,
                &runtime_config.governance,
            )
        } else {
            crate::policy::PolicyEngine::load_for_governance_with_default_policy_path(
                resolved_agent_definition.root_dir.as_deref(),
                resolved_agent_definition.policy_path.as_deref(),
                &runtime_config.governance,
            )
        };
    if let Some(memory_dir) = runtime_config.memory_store_backing.as_deref()
        && let Err(err) = crate::prompts::ensure_memory_store_layout_at(memory_dir)
    {
        warn!(
            path = %memory_dir.display(),
            error = %err,
            "Failed to initialize Memory Store layout; continuing without bootstrap writes"
        );
    }
    let rollouts_dir = config
        .store_bindings
        .as_ref()
        .map(|stores| stores.rollouts.clone());
    let rollout_cwd = config.namespace_cwd.clone();
    let recovery_rollout_path = config.recovery_rollout_path;
    let initial_context_taint = config.initial_context_taint;
    let generation_capabilities = crate::provider_capabilities_for_config(&core_config);
    let mut prompt_cache =
        super::prompt_cache::PromptAssemblyCache::with_fixed_capability_view_and_overrides(
            resolved_agent_definition.capability_view.clone(),
            resolved_agent_definition.skill_overrides.clone(),
            resolved_agent_definition.persona_dirs.clone(),
            host_capabilities,
        );
    prompt_cache.set_fixed_definition_persona_section(resolved_agent_definition.persona_context);
    prompt_cache.set_system_prompt_mode(runtime_config.system_prompt_mode.clone());
    prompt_cache.set_memory_store_dir(
        core_config
            .memory
            .enabled
            .then(|| core_config.memory.store_dir.clone())
            .flatten(),
    );

    let recorder = Arc::new(OnceLock::new());
    let runtime_recorder = recorder.clone();

    // Spawn the main runtime task
    let task_handle = tokio::spawn(async move {
        let process_path = match environment.process_files().process_path() {
            Ok(path) => path,
            Err(err) => {
                let _ = ready_tx.send(Err(format!("{:#}", err)));
                return;
            }
        };
        let agent_path = environment.agent_path().to_string();
        let model = core_config.effective_model().to_string();
        let machine_request_controls = match crate::resolve_runtime_request_controls(
            &core_config,
            generation_capabilities,
            runtime_config.request_control_intent,
        ) {
            Ok(controls) => controls,
            Err(err) => {
                let _ = ready_tx.send(Err(format!("{:#}", err)));
                return;
            }
        };
        let initial_reasoning_effort = machine_request_controls.reasoning_effort();
        let startup = match Box::pin(initialize_agent_machine(
            AgentMachineLaunchContext {
                process_path: &process_path,
                agent_path: &agent_path,
                model: &model,
                memory_store_backing: runtime_config.memory_store_backing.as_deref(),
            },
            recovery_rollout_path.as_ref(),
            rollouts_dir.as_ref(),
            runtime_config.durability_required,
            Some(rollout_cwd.as_path()),
            machine_request_controls,
        ))
        .await
        {
            Ok(startup) => startup,
            Err(err) => {
                let _ = ready_tx.send(Err(format!("{:#}", err)));
                return;
            }
        };
        let mut machine = startup.machine;
        machine
            .apply_inherited_taint_durable(initial_context_taint)
            .await;
        if let Some(budget) = &mut machine.task_budget
            && let Err(error) = environment.task_budget_binding.bind(budget).await
        {
            let _ = ready_tx.send(Err(format!("restore task budget ancestry: {error:#}")));
            return;
        }
        if let Err(error) = environment
            .publish_evaluation(machine.evaluation_observation.clone())
            .await
        {
            let _ = ready_tx.send(Err(format!("publish Machine evaluation: {error:#}")));
            return;
        }
        let work = match machine
            .owner_work
            .as_ref()
            .map(|w| w.projection())
            .transpose()
        {
            Ok(work) => work,
            Err(error) => {
                let _ = ready_tx.send(Err(format!("invalid Machine work: {error:#}")));
                return;
            }
        };
        if let Err(error) = environment.publish_work(work).await {
            let _ = ready_tx.send(Err(format!("publish Machine work: {error:#}")));
            return;
        }
        let _ = runtime_recorder.set(machine.recorder());
        let environment = environment
            .with_action_recorder(machine.recorder())
            .with_trust_posture(runtime_config.trust_posture);
        if recovery_rollout_path.is_some()
            && let Err(error) = environment
                .agent_files()
                .restore_dialogue(machine.messages())
                .await
        {
            let _ = ready_tx.send(Err(format!("restore Agent dialogue: {error:#}")));
            return;
        }
        let completed_directory_ids = match recovery_rollout_path.as_ref() {
            Some(path) => match environment.agent_files().restore_actions(path).await {
                Ok(ids) => ids,
                Err(error) => {
                    let _ = ready_tx.send(Err(format!("restore Action evidence: {error:#}")));
                    return;
                }
            },
            None => HashSet::new(),
        };
        let mut state = RuntimeLoopState {
            machine,
            environment,
            core_config,
            runtime_config,
            prompt_cache,
        };
        let initial_knowledge = state.environment.read_project_knowledge_section().await;
        state
            .prompt_cache
            .set_project_knowledge_section(initial_knowledge);
        let initial_ledger = (!state.runtime_config.ephemeral_context)
            .then_some(state.runtime_config.project_startup_context.as_ref())
            .flatten()
            .and_then(super::project_startup::render_project_startup_context);
        state
            .prompt_cache
            .set_project_ledger_section(initial_ledger);
        let queue_paused = state
            .machine
            .input_queue()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .paused
            || state.machine.has_pending_interaction();
        match super::ui_surfaces::initialize(
            &state.agent_files(),
            queue_paused,
            recovery_rollout_path.is_some() && state.machine.has_unknown_effects(),
        )
        .await
        {
            Ok(()) => {}
            Err(err) => {
                let _ = ready_tx.send(Err(format!("{:#}", err)));
                return;
            }
        };

        super::task_budget::publish_state(&state).await;
        super::smart_approval::publish_state_system1(&mut state).await;
        if let Err(error) = super::task_budget::publish_wait(&mut state).await {
            let _ = ready_tx.send(Err(format!("restore task budget wait: {error:#}")));
            return;
        }
        if let Err(error) = super::task_budget::publish_inherited_wait(&mut state).await {
            let _ = ready_tx.send(Err(format!("restore inherited budget wait: {error:#}")));
            return;
        }

        info!(
            process_path = %state.process_path(),
            agent_path = %state.agent_path(),
            "Agent runtime started"
        );

        // Main event loop with graceful shutdown support and interruptible submissions.
        let mut submissions_closed = false;
        let mut shutdown_requested = false;

        let mut queues = RuntimeSubmissionQueues::new(state.machine.input_queue());
        queues.completed_directory_ids = completed_directory_ids;
        queues.recorder = state.machine.input_recorder();
        queues.model_process_path = state.process_path();
        queues.environment = Some(state.environment.clone());
        queues.observe_budget_wait_model(&state);
        if let Err(error) = queues.initialize_process_observations(&state).await {
            let _ = ready_tx.send(Err(format!("{error:#}")));
            return;
        }
        state.prompt_cache.ensure_skills_snapshot().ok();
        if let Err(error) = state.publish_ensured_skills().await {
            let _ = ready_tx.send(Err(format!("initialize Skill observation: {error:#}")));
            return;
        }
        let _ = ready_tx.send(Ok(startup.metadata));

        let mut namespace_ready: VecDeque<Result<super::transition::RuntimeControlEvent>> =
            VecDeque::new();
        let mut namespace_batch_admitted = false;
        use control_plane::Settlement;
        let mut settlement = Settlement::Initial;
        loop {
            queues.publish_directory_actions(&state.agent_files()).await;
            queues.observe_budget_wait_model(&state);
            queues.observe_models().await;
            super::queue_publication::observe(&queues.outer_queue).await;
            if !shutdown_requested && !namespace_batch_admitted {
                match state.agent_files().read_ready_runtime_events().await {
                    Ok(ready) => namespace_ready.extend(ready),
                    Err(error) => namespace_ready.push_back(Err(error)),
                }
                namespace_batch_admitted = true;
            }
            let mut from_queue = false;
            let queued_item = if shutdown_requested {
                queues.pop_outer_deferred()
            } else if let Some(namespace_control) = namespace_ready.pop_front() {
                match namespace_control {
                    Ok(super::transition::RuntimeControlEvent::Submission(submission, corr)) => {
                        if let Some(corr) = corr {
                            queues.register_ctl_correlation(&submission.id, corr);
                        }
                        Some(QueuedRuntimeItem::Submission(submission))
                    }
                    Ok(super::transition::RuntimeControlEvent::ImmediateControlFailure(
                        ui_event,
                    )) => {
                        settlement.invalidate();
                        control_plane::emit_immediate_control_failure(
                            &state.agent_files(),
                            ui_event,
                        )
                        .await;
                        continue;
                    }
                    Err(err) => {
                        error!(
                            error = %format!("{err:#}"),
                            "Failed to read namespace input/control event"
                        );
                        None
                    }
                }
            } else if let Some(input) = queues.admit_api_before_dispatch(&mut sub_rx).await {
                Some(QueuedRuntimeItem::Submission(input))
            } else if let Some(queued_item) = if state.machine.has_pending_interaction() {
                None
            } else {
                queues.pop_outer()
            } {
                from_queue = true;
                namespace_batch_admitted = false;
                Some(queued_item)
            } else if let Some(namespace_resume) =
                read_pending_namespace_resume_submission(&state).await
            {
                match namespace_resume {
                    Ok(submission) => Some(QueuedRuntimeItem::Submission(submission)),
                    Err(err) => {
                        error!(
                            error = %format!("{err:#}"),
                            "Failed to read namespace answered request response"
                        );
                        None
                    }
                }
            } else if submissions_closed {
                None
            } else {
                control_plane::maybe_emit_agent_settled(
                    &state,
                    &queues,
                    namespace_ready.is_empty(),
                    &mut settlement,
                )
                .await;
                namespace_batch_admitted = false;
                let namespace_control = state.agent_files();
                let poll_pending_namespace_response = state.machine.has_pending_interaction();
                tokio::select! {
                    submission = sub_rx.recv() => submission.map(QueuedRuntimeItem::Submission),
                    _ = tokio::time::sleep(NAMESPACE_PENDING_RESPONSE_POLL_INTERVAL) => {
                        match read_pending_namespace_event(&namespace_control).await {
                            Some(Ok(super::transition::RuntimeControlEvent::Submission(submission, corr))) => {
                                if let Some(corr) = corr {
                                    queues.register_ctl_correlation(&submission.id, corr);
                                }
                                Some(QueuedRuntimeItem::Submission(submission))
                            }
                            Some(Ok(super::transition::RuntimeControlEvent::ImmediateControlFailure(ui_event))) => {
                                settlement.invalidate();
                                control_plane::emit_immediate_control_failure(&namespace_control, ui_event).await;
                                None
                            }
                            Some(Err(err)) => {
                                error!(
                                    error = %format!("{err:#}"),
                                    "Failed to read namespace input/control event"
                                );
                                None
                            }
                            None if poll_pending_namespace_response => {
                                match read_pending_namespace_resume_submission(&state).await {
                                    Some(Ok(submission)) => Some(QueuedRuntimeItem::Submission(submission)),
                                    Some(Err(err)) => {
                                        error!(
                                            error = %format!("{err:#}"),
                                            "Failed to read namespace answered request response"
                                        );
                                        None
                                    }
                                    None => None,
                                }
                            }
                            None => None,
                        }
                    }
                    _ = shutdown_rx.recv() => {
                        shutdown_requested = true;
                        submissions_closed = true;
                        None
                    }
                }
            };

            let Some(queued_item) = queued_item else {
                if shutdown_requested || submissions_closed {
                    if shutdown_requested {
                        info!(
                            process_path = %state.agent_path(),
                            "Shutdown signal received, stopping runtime"
                        );
                    }
                    break;
                }
                continue;
            };

            match queued_item {
                QueuedRuntimeItem::Submission(mut submission) => {
                    // Directory, session and duplicate controls can all publish
                    // an event and return before ordinary turn admission.
                    settlement.invalidate();
                    if queues
                        .handle_directory_selection(&mut state, &submission)
                        .await
                    {
                        continue;
                    }
                    if Box::pin(queues.handle_session_controls(
                        &mut state,
                        &submission,
                        rollouts_dir.as_deref(),
                        Some(rollout_cwd.as_path()),
                        &model,
                        initial_reasoning_effort,
                    ))
                    .await
                    {
                        if matches!(submission.op, alan_agent_protocol::Op::ResetSession) {
                            settlement = Settlement::Pending;
                            namespace_batch_admitted = false;
                        }
                        continue;
                    }
                    if queues
                        .outer_queue
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .settled_ids
                        .contains(&submission.id)
                    {
                        queues
                            .emit_ctl_result(
                                &state.agent_files(),
                                &submission.id,
                                false,
                                Some("submission already settled".to_owned()),
                            )
                            .await;
                        continue;
                    }
                    match queues.admit_input(&submission).await {
                        Ok(crate::agent_machine::input_queue::AdmissionDisposition::AlreadyAdmitted)
                            if !from_queue => continue,
                        Ok(_) => {}
                        Err(error) => {
                            queues.reject_admission(&submission, &error).await;
                            queues
                                .emit_ctl_result(
                                    &state.agent_files(),
                                    &submission.id,
                                    false,
                                    Some(error.to_string()),
                                )
                                .await;
                            settlement = Settlement::Pending;
                            namespace_batch_admitted = false;
                            continue;
                        }
                    }
                    if matches!(submission.op, alan_agent_protocol::Op::Interrupt)
                        && submission.intent != alan_agent_protocol::InputIntent::Command
                        && state.machine.has_pending_interaction()
                    {
                        queues.pause();
                    }
                    if queues
                        .handle_control(&submission, &state.agent_files(), None)
                        .await
                    {
                        if !state.machine.has_pending_interaction() {
                            let files = state.agent_files();
                            let result = if queues.is_paused() {
                                super::ui_surfaces::paused(&files, None).await
                            } else {
                                super::ui_surfaces::turn_completed(&files, false).await
                            };
                            if let Err(error) = result {
                                warn!(%error, "Failed to publish queue activity");
                            }
                        }
                        settlement = Settlement::Pending;
                        namespace_batch_admitted = false;
                        continue;
                    }
                    if matches!(
                        submission.op,
                        alan_agent_protocol::Op::InterruptSubmission { .. }
                    ) {
                        // A matching suspended input has no live future/token to cancel.
                        submission.op = alan_agent_protocol::Op::Interrupt;
                    }
                    // Only boundary controls may overtake admitted work. Ordinary
                    // Machine controls share the same FIFO as Turn/Input records.
                    if ((!from_queue || !queues.pending_directory_actions.is_empty())
                        && !matches!(
                            submission.op,
                            alan_agent_protocol::Op::Interrupt
                                | alan_agent_protocol::Op::Resume { .. }
                        ))
                        || ((queues.is_paused() || state.machine.has_pending_interaction())
                            && matches!(
                                submission.op,
                                alan_agent_protocol::Op::Turn { .. }
                                    | alan_agent_protocol::Op::Input { .. }
                            ))
                    {
                        queues.push_outer_submission(submission);
                        continue;
                    }
                    if let Err(error) = queues.activate_binding(&submission).await {
                        queues
                            .fail_accepted_input(
                                &submission,
                                &error,
                                "Captured callable unavailable; input excluded without execution.",
                            )
                            .await;
                        queues
                            .emit_ctl_result(
                                &state.agent_files(),
                                &submission.id,
                                false,
                                Some(error.to_string()),
                            )
                            .await;
                        settlement = Settlement::Pending;
                        namespace_batch_admitted = false;
                        continue;
                    }
                    if matches!(
                        submission.op,
                        alan_agent_protocol::Op::Input {
                            mode: alan_agent_protocol::InputMode::Steer,
                            ..
                        }
                    ) && !state.machine.is_turn_active()
                    {
                        let reason = alan_agent_protocol::STEER_WITHOUT_TURN;
                        queues
                            .fail_accepted_input(
                                &submission,
                                &anyhow::anyhow!("orphan steering input"),
                                reason,
                            )
                            .await;
                        queues
                            .emit_ctl_result(
                                &state.agent_files(),
                                &submission.id,
                                false,
                                Some(reason.to_owned()),
                            )
                            .await;
                        settlement = Settlement::Pending;
                        namespace_batch_admitted = false;
                        continue;
                    }
                    debug!(?submission.id, "Received submission");
                    let active_submission_id = submission.id.clone();
                    let accepts_inband = accepts_inband_submissions(&submission.op);
                    let active_intent = submission.intent;

                    let cancel = CancellationToken::new();

                    let broker_for_submission = queues.active_turn_broker.clone();
                    let namespace_control = state.agent_files();
                    let namespace_heartbeat = state.agent_files();
                    let mut budget_observer = super::task_budget::BudgetObserver::new(&state);
                    let submission_fut = Box::pin(advance_accepted_submission(
                        &mut state,
                        submission,
                        &broker_for_submission,
                        &cancel,
                    ));
                    let mut heartbeat_interval = tokio::time::interval(Duration::from_secs(5));
                    heartbeat_interval.set_missed_tick_behavior(MissedTickBehavior::Delay);

                    let monitor_stop = CancellationToken::new();
                    let observer = Box::pin(async {
                        loop {
                            queues.publish_directory_actions(&namespace_control).await;
                            queues.observe_models().await;
                            super::queue_publication::observe(&queues.outer_queue).await;
                            budget_observer.observe().await;
                            tokio::select! {
                                _ = monitor_stop.cancelled() => break,
                                incoming = sub_rx.recv(), if !submissions_closed => {
                                    match incoming {
                                        Some(incoming) => {
                                            if queues.handle_control(&incoming, &namespace_control, Some(&cancel)).await {
                                                continue;
                                            }
                                            queues.admit_during_submission(incoming, active_intent, accepts_inband).await;
                                        }
                                        None => {
                                            submissions_closed = true;
                                            cancel.cancel();
                                        }
                                    }
                                }
                                _ = tokio::time::sleep(NAMESPACE_PENDING_RESPONSE_POLL_INTERVAL) => {
                                    let (events, _) = queues.read_ready_namespace_submissions(&namespace_control).await;
                                    for event in events {
                                        match event {
                                            Ok(incoming) => {
                                                // A machine/ctl interrupt must cancel the
                                                // running generation/tool immediately, like
                                                // an Op::Interrupt arriving on sub_rx.
                                                if queues.handle_control(&incoming, &namespace_control, Some(&cancel)).await {
                                                    continue;
                                                }
                                                queues.admit_during_submission(incoming, active_intent, accepts_inband).await;
                                            }
                                            Err(err) => {
                                                let error_msg = format!("Failed to read namespace input/control event: {err:#}");
                                                error!(error = %error_msg);
                                                let _ = super::ui_surfaces::warning(
                                                    &namespace_heartbeat,
                                                    error_msg,
                                                ).await;
                                            }
                                        }
                                    }
                                }
                                _ = heartbeat_interval.tick() => {
                                    if let Err(err) = super::ui_surfaces::heartbeat(&namespace_heartbeat).await {
                                        warn!(error = %err, "Failed to write runtime activity heartbeat");
                                    }
                                }
                                _ = shutdown_rx.recv() => {
                                    shutdown_requested = true;
                                    submissions_closed = true;
                                    cancel.cancel();
                                }
                            }
                        }
                    });
                    let outcome =
                        monitor::drive_with_monitor(submission_fut, observer, &monitor_stop).await;
                    let terminal_ui_result = match &outcome.result {
                        Ok(TransitionCompletion::Paused) => Ok(()),
                        Ok(TransitionCompletion::Completed) => {
                            super::ui_surfaces::turn_completed(&namespace_heartbeat, false).await
                        }
                        Err(err) => {
                            super::ui_surfaces::turn_failed(
                                &namespace_heartbeat,
                                &format!("Error handling submission: {err}"),
                                Some(&state.machine),
                            )
                            .await
                        }
                    };
                    if let Err(err) = terminal_ui_result {
                        warn!(error = %err, "Failed to write terminal runtime state");
                    }
                    if outcome.requeue_inband_submissions {
                        let _ = queues
                            .requeue_active_turn_leftovers(&mut state.machine)
                            .await;
                    }
                    if let Err(e) = &outcome.result {
                        let error_msg = format!("Error handling submission: {}", e);
                        error!(error = %error_msg);
                    }
                    if cancel.is_cancelled() {
                        queues.pause();
                    }
                    if queues.is_paused() {
                        let _ = super::ui_surfaces::paused(
                            &namespace_heartbeat,
                            state
                                .machine
                                .has_pending_interaction()
                                .then_some(&state.machine),
                        )
                        .await;
                    }
                    queues
                        .emit_ctl_result_for_outcome(
                            &namespace_heartbeat,
                            &active_submission_id,
                            &outcome.result,
                        )
                        .await;
                    settlement = Settlement::Pending;
                    namespace_batch_admitted = false;
                    queues
                        .outer_queue
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .pending
                        .extend(
                            outcome
                                .deferred_actions
                                .into_iter()
                                .map(QueuedRuntimeItem::Deferred),
                        );
                }
                QueuedRuntimeItem::Deferred(action) => {
                    control_plane::maybe_emit_agent_settled(
                        &state,
                        &queues,
                        namespace_ready.is_empty(),
                        &mut settlement,
                    )
                    .await;
                    queues.deferred_model_started().await;
                    let action_for_requeue = action.clone();
                    let mut requeue_if_cancelled = false;
                    let mut invalidate_settlement = false;
                    let cancel = CancellationToken::new();
                    let namespace_control = state.agent_files();
                    let action_fut = Box::pin(run_deferred_runtime_action_with_cancel(
                        &mut state, action, &cancel,
                    ));

                    let monitor_stop = CancellationToken::new();
                    let observer = Box::pin(async {
                        loop {
                            queues.publish_directory_actions(&namespace_control).await;
                            queues.observe_models().await;
                            tokio::select! {
                                _ = monitor_stop.cancelled() => break,
                                incoming = sub_rx.recv(), if !submissions_closed => {
                                    match incoming {
                                        Some(incoming) => {
                                            let (requeue, invalidate) = queues
                                                .handle_during_deferred(incoming, &namespace_control, &cancel)
                                                .await;
                                            requeue_if_cancelled |= requeue;
                                            invalidate_settlement |= invalidate;
                                        }
                                        None => {
                                            submissions_closed = true;
                                        }
                                    }
                                }
                                _ = tokio::time::sleep(NAMESPACE_PENDING_RESPONSE_POLL_INTERVAL) => {
                                    let (events, published_failure) = queues.read_ready_namespace_submissions(&namespace_control).await;
                                    invalidate_settlement |= published_failure;
                                    for event in events {
                                        match event {
                                            Ok(incoming) => {
                                                let (requeue, invalidate) = queues
                                                    .handle_during_deferred(incoming, &namespace_control, &cancel)
                                                    .await;
                                                requeue_if_cancelled |= requeue;
                                                invalidate_settlement |= invalidate;
                                            }
                                            Err(err) => {
                                                error!(
                                                    error = %format!("{err:#}"),
                                                    "Failed to read namespace input/control event during deferred action"
                                                );
                                            }
                                        }
                                    }
                                }
                                _ = shutdown_rx.recv() => {
                                    shutdown_requested = true;
                                    submissions_closed = true;
                                }
                            }
                        }
                    });
                    let exit =
                        monitor::drive_with_monitor(action_fut, observer, &monitor_stop).await;
                    queues.deferred_model = None;
                    queues.observe_models().await;
                    if should_requeue_deferred_action(requeue_if_cancelled, exit) {
                        queues.push_outer_deferred(action_for_requeue);
                    }
                    if invalidate_settlement || !matches!(settlement, Settlement::Published) {
                        settlement = Settlement::Pending;
                    }
                    namespace_batch_admitted = false;
                }
            }
        }

        info!(
            process_path = %state.agent_path(),
            "Agent runtime stopped"
        );
        if let Err(error) = state
            .environment
            .async_workstreams()
            .quiesce_and_flush_all(Duration::from_secs(5))
            .await
        {
            warn!(%error, "Failed to quiesce async child workstreams on shutdown");
        }
        state.machine.flush().await;
    });

    Ok(RuntimeController::spawned(
        sub_tx,
        shutdown_tx,
        task_handle,
        ready_rx,
        recorder,
        operation_cleanup,
        async_workstreams,
    ))
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
