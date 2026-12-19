//! Memory Store surface finalization and deferred promotion for one completed turn.

use crate::agent_machine::DeferredRuntimeAction;

mod runtime_inputs;

pub(super) use runtime_inputs::TurnMemoryRuntime;

#[derive(Debug, Clone, Copy)]
pub(super) struct FinalizeTurnMemoryRequest {
    pub(super) surfaces_refreshed: bool,
    pub(super) surfaces_context: &'static str,
    pub(super) promotion_context: &'static str,
}

pub(super) async fn finalize_turn_memory_best_effort(
    runtime: TurnMemoryRuntime<'_>,
    request: FinalizeTurnMemoryRequest,
) {
    if !request.surfaces_refreshed {
        super::memory_surfaces::refresh_turn_memory_surfaces_for_project_best_effort(
            runtime.machine,
            runtime.memory_dir.as_deref(),
            &runtime.process_path,
            runtime.project_cwd.as_deref(),
            request.surfaces_context,
        )
        .await;
    }

    let mut promotion_job = super::memory_promotion::build_turn_memory_promotion_job(
        runtime.machine,
        runtime.memory_dir.clone(),
        runtime.process_path,
        runtime.llm_request_timeout_secs,
        request.promotion_context,
    );
    let dream_job = super::memory_dream::build_opportunistic_memory_dream_job(
        runtime.machine,
        runtime.memory_dir,
        runtime.llm_request_timeout_secs,
        runtime.dream_llm_eval_judge,
        request.promotion_context,
    );

    if let (Some(promo), Some(_)) = (&mut promotion_job, &dream_job) {
        // Keep the shared turn task budget open until the trailing dream job settles it.
        promo.settle_budget_on_complete = false;
    }

    if let Some(job) = promotion_job {
        runtime
            .machine
            .push_deferred_runtime_action(DeferredRuntimeAction::TurnMemoryPromotion(job));
    }

    if let Some(job) = dream_job {
        runtime
            .machine
            .push_deferred_runtime_action(DeferredRuntimeAction::OpportunisticMemoryDream(job));
    }
}

pub(super) async fn run_deferred_runtime_action_with_cancel(
    generation: super::transition::NamespaceGeneration,
    action: DeferredRuntimeAction,
    cancel: &tokio_util::sync::CancellationToken,
) -> super::transition::DeferredRuntimeActionExit {
    use super::transition::DeferredRuntimeActionExit;
    match action {
        DeferredRuntimeAction::TurnMemoryPromotion(job) => {
            if let Some(budget) = &job.budget
                && let Err(error) = budget.resume().await
            {
                tracing::warn!(%error, "Deferred memory job's original task budget is closed");
                return DeferredRuntimeActionExit::Completed;
            }
            let generation = generation.with_task_budget(job.budget.clone());
            let result =
                super::memory_promotion::run_turn_memory_promotion_job_for_runtime_with_cancel(
                    &generation,
                    &job,
                    cancel,
                )
                .await;
            let should_settle = job.settle_budget_on_complete || cancel.is_cancelled();
            if should_settle
                && let Some(budget) = &job.budget
                && let Err(error) = budget.settle(!cancel.is_cancelled()).await
            {
                tracing::warn!(%error, "Failed to settle deferred memory task budget");
            }
            match result {
                Ok(()) => DeferredRuntimeActionExit::Completed,
                Err(_) if cancel.is_cancelled() => DeferredRuntimeActionExit::Cancelled,
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        context = job.warning_context,
                        "Failed to capture confirmed turn memory"
                    );
                    DeferredRuntimeActionExit::Completed
                }
            }
        }
        DeferredRuntimeAction::OpportunisticMemoryDream(job) => {
            super::memory_dream::run_deferred_dream_action(generation, job, cancel).await
        }
    }
}
