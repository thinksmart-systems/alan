use alan_agent_protocol::{ConfinedTrustPosture, Op, Submission};
use anyhow::Result;
use tracing::warn;

use super::super::transition::{NamespaceAgentFiles, RuntimeLoopState};
use super::super::{queue_publication, task_budget, turn_support, ui_surfaces};
use super::{QueuedRuntimeItem, RuntimeSubmissionQueues, best_effort_durability_warning};
use crate::policy::TrustPosture;

impl RuntimeSubmissionQueues {
    /// Handle settled session-level controls (`ResetSession`, `ResetContextTaint`, and `SetTrustPosture`).
    ///
    /// Must run before input queue admission so controls work cleanly even while
    /// the queue is paused or a previous turn left a pending interaction.
    pub(super) async fn handle_session_controls(
        &mut self,
        state: &mut RuntimeLoopState,
        submission: &Submission,
        rollouts_dir: Option<&std::path::Path>,
        rollout_cwd: Option<&std::path::Path>,
        model_name: &str,
        reasoning_effort: Option<alan_agent_protocol::ReasoningEffort>,
    ) -> bool {
        match &submission.op {
            Op::SetTrustPosture {
                posture,
                confined_trusted,
            } => {
                let files = state.agent_files();
                let current = state.runtime_config.trust_posture;
                if current == TrustPosture::HostAccountTrusted {
                    let msg =
                        "Trust posture HostAccountTrusted cannot be modified via runtime control.";
                    if let Err(err) = ui_surfaces::warning(&files, msg).await {
                        warn!(error = %err, "Failed to emit trust posture refusal notice");
                    }
                    self.emit_ctl_result(&files, &submission.id, false, Some(msg.to_owned()))
                        .await;
                    return true;
                }
                let next = match ConfinedTrustPosture::resolve(*posture, *confined_trusted) {
                    ConfinedTrustPosture::Governed => TrustPosture::Governed,
                    ConfinedTrustPosture::ConfinedSmart => TrustPosture::ConfinedSmart,
                    ConfinedTrustPosture::ConfinedTrusted => TrustPosture::ConfinedTrusted,
                };
                let is_downgrade = next != current && next.is_equal_or_narrower_than(current);
                state.runtime_config.trust_posture = next;
                state.environment.set_trust_posture(next);
                if is_downgrade {
                    state.machine.invalidate_approvals_on_posture_downgrade();
                    state.environment.bump_posture_authority_revision();
                }
                let message = match next {
                    TrustPosture::ConfinedTrusted => {
                        "Trust posture set to ConfinedTrusted (confined trust enabled; OS sandbox active)."
                    }
                    TrustPosture::ConfinedSmart => {
                        "Trust posture set to ConfinedSmart (adaptive confined smart review enabled)."
                    }
                    TrustPosture::Governed => {
                        "Trust posture set to Governed (confirmation prompts enabled)."
                    }
                    TrustPosture::HostAccountTrusted => {
                        unreachable!()
                    }
                };
                if let Err(err) = ui_surfaces::warning(&files, message).await {
                    warn!(error = %err, "Failed to emit trust posture update notice");
                }
                let role = (next == TrustPosture::ConfinedSmart).then(|| "system1".to_string());
                let system1_snapshot = state.machine.set_system1_evaluator_metadata(
                    role,
                    None,
                    Some(alan_agent_protocol::UiSystem1Calibration::Unavailable),
                );
                super::super::smart_approval::publish_system1_snapshot(&files, &system1_snapshot)
                    .await;
                task_budget::publish_state(state).await;
                self.emit_ctl_result(&files, &submission.id, true, Some(message.to_owned()))
                    .await;
                true
            }
            Op::ResetSession => {
                let (ok, detail) = self
                    .execute_reset_session(
                        state,
                        rollouts_dir,
                        rollout_cwd,
                        model_name,
                        reasoning_effort,
                    )
                    .await;
                self.emit_ctl_result(&state.agent_files(), &submission.id, ok, Some(detail))
                    .await;
                true
            }
            Op::ResetContextTaint => {
                let files = state.agent_files();
                let cleared = state
                    .machine
                    .reset_context_taint_durable("explicit_human_reset")
                    .await;
                for ws in state.environment.async_workstreams().list() {
                    if ws.state.is_terminal() && ws.context_tainted {
                        state
                            .machine
                            .mark_tainted_async_run_observed(&ws.child_run_id);
                    }
                }
                let message = if cleared {
                    "Context taint cleared by explicit operator reset."
                } else {
                    "Context is already clean (not tainted)."
                };
                if let Err(err) = ui_surfaces::warning(&files, message).await {
                    warn!(error = %err, "Failed to emit context taint reset notice");
                }
                self.emit_ctl_result(&files, &submission.id, true, Some(message.to_owned()))
                    .await;
                true
            }
            _ => false,
        }
    }

    async fn execute_reset_session(
        &mut self,
        state: &mut RuntimeLoopState,
        rollouts_dir: Option<&std::path::Path>,
        rollout_cwd: Option<&std::path::Path>,
        model_name: &str,
        reasoning_effort: Option<alan_agent_protocol::ReasoningEffort>,
    ) -> (bool, String) {
        if let Err(err) = state
            .environment
            .async_workstreams()
            .quiesce_for_reset(std::time::Duration::from_secs(5))
            .await
        {
            warn!(error = %format!("{err:#}"), "Failed to quiesce active async workstreams before session reset");
        }
        let files = state.agent_files();
        let host_mount_requests = state.environment.host_mount_requests();
        if let Err(err) = turn_support::reset_turn_after_cancelling_host_mounts(
            &mut state.machine,
            &files,
            &host_mount_requests,
        )
        .await
        {
            warn!(error = %format!("{err:#}"), "Failed to cancel pending requests before session reset");
        }

        if let Some(environment) = &self.environment {
            let cleared = {
                let mut bindings = environment.model_bindings.lock().await;
                if let Some(authority) = &bindings.authority
                    && matches!(authority.capture_initial().await, Ok(None))
                {
                    bindings.confirmed = None;
                    bindings.captured.clear();
                    true
                } else {
                    false
                }
            };
            if cleared {
                self.outer_queue
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .confirmed_binding = None;
            }
        }

        let effective_model = self
            .outer_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .confirmed_binding
            .as_ref()
            .map(|binding| binding.callable_binding.model.clone())
            .unwrap_or_else(|| model_name.to_owned());

        let old_recorder = self.recorder.take();
        self.reset_queue_after_session_reset(&files, old_recorder.as_ref())
            .await;
        state.prompt_cache.reset_memory_bootstrap();
        state.runtime_config.ephemeral_context = true;
        state.runtime_config.project_startup_context = None;
        state.prompt_cache.set_project_ledger_section(None);

        let reset_outcome = match state
            .machine
            .reset_session(
                &state.process_path(),
                &effective_model,
                rollouts_dir,
                crate::rollout::RecorderOptions {
                    cwd: rollout_cwd,
                    reasoning_effort,
                    memory_store_id: state
                        .runtime_config
                        .memory_store_backing
                        .as_deref()
                        .map(crate::rollout::memory_store_id),
                },
            )
            .await
        {
            Ok(next_recorder) => {
                self.recorder = next_recorder;
                (true, "Started a fresh session.".to_owned())
            }
            Err(err) => {
                self.recorder = None;
                let message = if state.runtime_config.durability_required {
                    format!("Session reset without persistent rollout: {err:#}")
                } else {
                    best_effort_durability_warning(&err)
                };
                if let Err(publish_err) = ui_surfaces::warning(&files, message.clone()).await {
                    warn!(error = %publish_err, "Failed to emit session reset durability warning");
                }
                (!state.runtime_config.durability_required, message)
            }
        };
        for ws in state.environment.async_workstreams().list() {
            if ws.state.is_terminal() && ws.context_tainted {
                state
                    .machine
                    .mark_tainted_async_run_observed(&ws.child_run_id);
            }
        }

        if let Err(err) = task_budget::publish_wait(state).await {
            warn!(error = %format!("{err:#}"), "Failed to publish task budget wait after session reset");
        }
        if let Err(err) = task_budget::publish_inherited_wait(state).await {
            warn!(error = %format!("{err:#}"), "Failed to publish inherited budget wait after session reset");
        }
        if let Err(err) = ui_surfaces::plan_updated(&files, None, Vec::new()).await {
            warn!(error = %err, "Failed to clear plan snapshot after session reset");
        }
        if let Err(err) = ui_surfaces::turn_completed(&files, false).await {
            warn!(error = %err, "Failed to publish idle activity after session reset");
        }
        if let Err(err) = ui_surfaces::warning(&files, "Started a fresh session.").await {
            warn!(error = %err, "Failed to emit fresh session notice");
        }
        let system1_snapshot = state.machine.system1_snapshot();
        super::super::smart_approval::publish_system1_snapshot(&files, &system1_snapshot).await;
        task_budget::publish_state(state).await;
        self.observe_models().await;
        reset_outcome
    }

    async fn reset_queue_after_session_reset(
        &mut self,
        files: &NamespaceAgentFiles,
        old_recorder: Option<&crate::rollout::RolloutRecorder>,
    ) {
        let mut discarded_ids = Vec::new();
        {
            let mut queue = self
                .outer_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut kept_deferred = std::collections::VecDeque::new();
            while let Some(item) = queue.pending.pop_front() {
                match item {
                    QueuedRuntimeItem::Submission(sub) => {
                        discarded_ids.push(sub.id);
                    }
                    deferred @ QueuedRuntimeItem::Deferred(_) => {
                        kept_deferred.push_back(deferred);
                    }
                }
            }
            queue.pending = kept_deferred;
            while let Some(sub) = queue.inband.pop_front() {
                discarded_ids.push(sub.id);
            }
            while let Some(sub) = queue.buffered_inband_submissions.pop_front() {
                discarded_ids.push(sub.id);
            }
            queue.queued_next_turn_inputs.clear();
            queue.active_submission_ids.clear();
            queue.active_cancel_requested = false;
            queue.paused = false;
            queue.recovered = false;
            queue.queue_uncertain_ids.clear();
            queue.pending_binding_rejections.clear();
            for id in &discarded_ids {
                queue.settled_ids.insert(id.clone());
                queue.bindings.remove(id);
            }
        }

        if !discarded_ids.is_empty() {
            if let Err(err) = crate::agent_machine::input_queue::persist_input_removals(
                old_recorder,
                &discarded_ids,
            )
            .await
            {
                warn!(error = %format!("{err:#}"), "Failed to persist discarded queue removals on session reset");
            }
            for id in &discarded_ids {
                let _: Result<()> = super::queue_controls::publish_cancelled_input(
                    files,
                    id,
                    "Discarded by session reset.",
                )
                .await;
            }
            self.emit_discarded_ctl_results(files, &discarded_ids, "Discarded by session reset.")
                .await;
        }

        queue_publication::observe(&self.outer_queue).await;
    }
}
