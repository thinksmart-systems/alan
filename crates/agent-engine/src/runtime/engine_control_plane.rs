use std::collections::HashSet;

use alan_agent_protocol::{Submission, UiActivityState, UiEvent};
use anyhow::Context;
use tracing::warn;

use super::super::controller::{AgentMachineDurabilityState, RuntimeStartupMetadata};
use super::super::transition::{
    CtlCorrelation, NamespaceAgentFiles, RuntimeControlEvent, RuntimeLoopState,
    TransitionCompletion,
};
use super::super::turn_input::is_turn_inband_submission;
use super::queue_controls::requeue_leftover_inband_submissions;
use super::{RuntimeSubmissionQueues, best_effort_durability_warning};
use crate::agent_machine::{AgentMachine, input_queue::QueuedRuntimeItem};

pub(super) struct AgentMachineStartupOutcome {
    pub(super) machine: AgentMachine,
    pub(super) actions: Vec<crate::rollout::EventRecord>,
    pub(super) metadata: RuntimeStartupMetadata,
}

pub(super) struct AgentMachineLaunchContext<'a> {
    pub(super) process_path: &'a str,
    pub(super) agent_path: &'a str,
    pub(super) model: &'a str,
    pub(super) memory_store_backing: Option<&'a std::path::Path>,
}

pub(super) async fn initialize_agent_machine(
    launch: AgentMachineLaunchContext<'_>,
    recovery_rollout_path: Option<&std::path::PathBuf>,
    rollouts_dir: Option<&std::path::PathBuf>,
    durability_required: bool,
    rollout_cwd: Option<&std::path::Path>,
    request_controls: crate::ResolvedRequestControls,
) -> anyhow::Result<AgentMachineStartupOutcome> {
    let mut warnings = Vec::new();
    let options = crate::rollout::RecorderOptions {
        cwd: rollout_cwd,
        reasoning_effort: request_controls.reasoning_effort(),
        memory_store_id: launch
            .memory_store_backing
            .map(crate::rollout::memory_store_id),
    };

    let mut actions = Vec::new();
    let machine = if let Some(path) = recovery_rollout_path {
        let (machine, durability_error, recovered_actions) =
            AgentMachine::load_from_rollout_with_recorder_options(
                path,
                launch.process_path,
                launch.model,
                rollouts_dir.map(|dir| dir.as_path()),
                options,
                durability_required,
            )
            .await
            .with_context(|| {
                format!(
                    "Failed to recover selected Agent Machine rollout {}",
                    path.display()
                )
            })?;
        actions = recovered_actions;
        if let Some(error) = durability_error {
            warnings.push(best_effort_durability_warning(&error));
        }
        machine
    } else {
        match AgentMachine::new_with_recorder_options(
            launch.process_path,
            launch.model,
            rollouts_dir.map(|dir| dir.as_path()),
            options,
        )
        .await
        {
            Ok(machine) => machine,
            Err(err) => {
                if durability_required {
                    return Err(anyhow::anyhow!(
                        "Strict durability required: failed to create persistent machine: {}",
                        err
                    ));
                }

                warn!(error = %err, "Failed to create persistent machine; using in-memory machine");
                warnings.push(best_effort_durability_warning(&err));
                AgentMachine::new()
            }
        }
    };

    let mut metadata = RuntimeStartupMetadata::ready(
        launch.process_path.to_string(),
        launch.agent_path.to_string(),
        machine.rollout_id().map(str::to_string),
        machine.rollout_path().cloned(),
        AgentMachineDurabilityState {
            durable: machine.is_durable(),
            required: durability_required,
        },
        request_controls,
        warnings,
    );
    metadata.resumed_from_rollout_id = machine.resumed_from_rollout_id.clone();
    metadata.effects = machine.effect_reader();
    metadata.recovered_unknown_effects = machine.has_unknown_effects();
    metadata.evaluation_observation = machine.evaluation_observation.clone();
    Ok(AgentMachineStartupOutcome {
        metadata,
        machine,
        actions,
    })
}

pub(super) async fn publish_recovered_waits(state: &mut RuntimeLoopState) -> anyhow::Result<()> {
    super::super::task_budget::publish_wait(state)
        .await
        .context("restore task budget wait")?;
    super::super::task_budget::publish_inherited_wait(state)
        .await
        .context("restore inherited budget wait")?;
    super::super::transition::codemode_proposals::publish_pending_tool_replay_wait(state)
        .await
        .context("restore pending tool replay wait")?;
    Ok(())
}

impl RuntimeSubmissionQueues {
    pub(super) async fn admit_during_submission(
        &mut self,
        mut incoming: Submission,
        active_intent: alan_agent_protocol::InputIntent,
        accepts_inband: bool,
    ) {
        if self
            .outer_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .settled_ids
            .contains(&incoming.id)
        {
            return;
        }
        if active_intent == alan_agent_protocol::InputIntent::Command
            && incoming.intent != alan_agent_protocol::InputIntent::Command
            && let alan_agent_protocol::Op::Input { mode, .. } = &mut incoming.op
            && *mode == alan_agent_protocol::InputMode::Steer
        {
            *mode = alan_agent_protocol::InputMode::FollowUp;
        }
        match self.admit_input(&incoming).await {
            Ok(crate::agent_machine::input_queue::AdmissionDisposition::AlreadyAdmitted) => return,
            Ok(_) => {}
            Err(error) => {
                self.reject_admission(&incoming, &error).await;
                if let Some(files) = self.environment.as_ref().map(|e| e.agent_files()) {
                    self.emit_ctl_result(&files, &incoming.id, false, Some(error.to_string()))
                        .await;
                }
                return;
            }
        }
        match self.reject_incompatible_steer(&incoming).await {
            Ok(true) => return,
            Err(error) => {
                self.retain_durable_failure(&incoming, &error).await;
                return;
            }
            Ok(false) => {}
        }
        if accepts_inband
            && is_turn_inband_submission(&incoming)
            && self.active_turn_broker.push(incoming.clone()).await
        {
            return;
        }
        self.push_outer_submission(incoming);
    }

    pub(super) async fn requeue_active_turn_leftovers(
        &mut self,
        machine: &mut AgentMachine,
    ) -> usize {
        requeue_leftover_inband_submissions(&self.active_turn_broker, machine, &self.outer_queue)
            .await
    }

    pub(super) async fn read_ready_namespace_submissions(
        &mut self,
        namespace_control: &NamespaceAgentFiles,
    ) -> (Vec<anyhow::Result<Submission>>, bool) {
        let ready = match namespace_control.read_ready_runtime_events().await {
            Ok(ready) => ready,
            Err(error) => return (vec![Err(error)], false),
        };
        let mut out = Vec::with_capacity(ready.len());
        let mut published_immediate_failure = false;
        for event in ready {
            match event {
                Ok(RuntimeControlEvent::Submission(incoming, corr)) => {
                    if let Some(corr) = corr {
                        self.register_ctl_correlation(&incoming.id, corr);
                    }
                    out.push(Ok(incoming));
                }
                Ok(RuntimeControlEvent::ImmediateControlFailure(ui_event)) => {
                    emit_immediate_control_failure(namespace_control, ui_event).await;
                    published_immediate_failure = true;
                }
                Err(err) => out.push(Err(err)),
            }
        }
        (out, published_immediate_failure)
    }
    pub(super) fn register_ctl_correlation(
        &mut self,
        submission_id: &str,
        correlation: CtlCorrelation,
    ) {
        self.ctl_correlations
            .entry(submission_id.to_owned())
            .or_default()
            .push_back(correlation);
    }

    pub(super) fn take_ctl_correlation(&mut self, submission_id: &str) -> Option<CtlCorrelation> {
        let queue = self.ctl_correlations.get_mut(submission_id)?;
        let item = queue.pop_front();
        if queue.is_empty() {
            self.ctl_correlations.remove(submission_id);
        }
        item
    }

    pub(super) async fn emit_ctl_result(
        &mut self,
        files: &NamespaceAgentFiles,
        submission_id: &str,
        ok: bool,
        detail: Option<String>,
    ) {
        let Some(corr) = self.take_ctl_correlation(submission_id) else {
            return;
        };
        let event = UiEvent::ControlResult {
            id: corr.id,
            command: corr.command,
            ok,
            detail,
        };
        if let Err(error) = files.append_ui_event(&event).await {
            warn!(%error, submission_id, "Failed to publish ControlResult event");
        }
    }

    pub(super) async fn emit_ctl_result_for_outcome(
        &mut self,
        files: &NamespaceAgentFiles,
        submission_id: &str,
        result: &anyhow::Result<TransitionCompletion>,
    ) {
        let (ok, detail) = match result {
            Ok(_) => (true, None),
            Err(error) => (false, Some(error.to_string())),
        };
        self.emit_ctl_result(files, submission_id, ok, detail).await;
    }

    pub(super) async fn emit_discarded_ctl_results(
        &mut self,
        files: &NamespaceAgentFiles,
        discarded_ids: &[String],
        reason: &str,
    ) {
        for id in discarded_ids {
            self.emit_ctl_result(files, id, false, Some(reason.to_owned()))
                .await;
        }
    }
}

pub(super) async fn emit_immediate_control_failure(files: &NamespaceAgentFiles, event: UiEvent) {
    if let Err(error) = files.append_ui_event(&event).await {
        warn!(%error, "Failed to publish immediate ControlResult failure");
    }
}

pub(super) fn count_active_children(state: &RuntimeLoopState) -> usize {
    let mut active_ids = HashSet::new();
    for info in state.environment.async_workstreams().active() {
        active_ids.insert(info.child_run_id);
    }
    for record in state.environment.child_run_registry().list() {
        if !record.status.is_terminal() {
            active_ids.insert(record.id);
        }
    }
    active_ids.len()
}

pub(super) fn is_runtime_quiescent(
    state: &RuntimeLoopState,
    queues: &RuntimeSubmissionQueues,
    namespace_ready_empty: bool,
) -> bool {
    if !namespace_ready_empty
        || state.machine.has_pending_interaction()
        || state.machine.is_turn_active()
        || !queues.pending_directory_actions.is_empty()
    {
        return false;
    }
    let queue = queues
        .outer_queue
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    !queue.paused
        && !queue
            .pending
            .iter()
            .any(|item| !matches!(item, QueuedRuntimeItem::Deferred(_)))
        && queue.active_submission_ids.is_empty()
        && queue.inband.is_empty()
        && queue.buffered_inband_submissions.is_empty()
        && queue.queued_next_turn_inputs.is_empty()
        && queue.pending_binding_rejections.is_empty()
        && queue.queue_uncertain_ids.is_empty()
}

/// Before the first turn, a posture change alone must not complete a child.
/// Once idle has been published, a control receipt can displace that event.
/// Recheck actual quiescence after draining the batch, never on an idle tick.
pub(super) enum Settlement {
    Initial,
    Pending,
    Published,
}

impl Settlement {
    pub(super) fn invalidate(&mut self) {
        if matches!(self, Self::Published) {
            *self = Self::Pending;
        }
    }
}

pub(super) async fn maybe_emit_agent_settled(
    state: &RuntimeLoopState,
    queues: &RuntimeSubmissionQueues,
    namespace_ready_empty: bool,
    settlement: &mut Settlement,
) {
    if !matches!(settlement, Settlement::Pending)
        || !is_runtime_quiescent(state, queues, namespace_ready_empty)
    {
        return;
    }
    let files = state.agent_files();
    let Ok(activity) = files.read_ui_activity_snapshot().await else {
        return;
    };
    if activity.state != UiActivityState::Idle || !activity.waiting_submission_ids.is_empty() {
        return;
    }
    let active_children = count_active_children(state);
    let event = UiEvent::AgentSettled {
        quiesced: true,
        active_children,
        pending_requests: 0,
    };
    if let Err(error) = files.append_ui_event(&event).await {
        warn!(%error, "Failed to publish AgentSettled event");
        return;
    }
    *settlement = Settlement::Published;
}
