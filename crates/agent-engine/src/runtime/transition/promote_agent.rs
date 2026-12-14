//! A metadata-only Root operation. Keep the stream key and checkpoint intact.
use super::*;
use crate::runtime::{
    AsyncWorkstreamStatus, PROJECT_BINDING_VERSION, StreamLeaseGuard, WORKSTREAM_RECORD_VERSION,
    WorkstreamPersistence, WorkstreamState, WorkstreamWriteMode,
};
use alan_agent_protocol::{ContentPart, InputIntent, InputMode, PromoteAgentRequest};
use anyhow::{Context, ensure};

pub(super) async fn handle(
    state: &mut RuntimeLoopState,
    submission: &Submission,
    cancel: &CancellationToken,
) -> Result<bool> {
    let Op::Input { parts, mode } = &submission.op else {
        return Ok(false);
    };
    let [ContentPart::Structured { data }] = parts.as_slice() else {
        return Ok(false);
    };
    let Some(value) = data.get("promote_agent_v1") else {
        return Ok(false);
    };
    let req: PromoteAgentRequest = serde_json::from_value(value.clone())?;
    let validated = req.clone().into_submission().map_err(anyhow::Error::msg)?;
    ensure!(
        submission.intent == InputIntent::ForceAgent
            && *mode == InputMode::FollowUp
            && data.as_object().is_some_and(|o| o.len() == 1)
            && submission.id == validated.id,
        "promotion requires typed admission"
    );
    ensure!(
        state.environment.primary_boot == Some(req.boot_id)
            && state.agent_path() == format!("/agent/{}", req.root_pid)
            && !state.machine.has_pending_interaction()
            && !cancel.is_cancelled(),
        "Root unavailable for promotion"
    );

    let (store, dir) = state.runtime_config.delegated_workstream_refs();
    let store = store.context("project unavailable")?;
    ensure!(store.project_key == req.project_key, "project changed");
    let completed = state
        .environment
        .async_workstreams()
        .dispatches()
        .into_iter()
        .find(|row| {
            row.child_run_id == req.child_run_id.to_string()
                && row.child_pid == req.child_pid.to_string()
                && row.stream_name.as_ref() == Some(&req.stream_name)
                && row.action_id.as_ref() == Some(&req.action_id)
                && row.state == AsyncWorkstreamStatus::Completed
        })
        .context("completed dispatch unavailable")?;
    ensure!(
        store
            .opaque_reference(completed.rollout_ref.as_deref())
            .as_ref()
            == Some(&req.rollout_ref),
        "dispatch evidence changed"
    );
    let source = store.clone();
    let name = req.stream_name;
    let (lease, mut record) = tokio::task::spawn_blocking(move || -> Result<_> {
        let project = &source.project_key;
        let root = &source.projects_root;
        let lease = StreamLeaseGuard::for_interactive_edit(root, project, &name)
            .map_err(|_| anyhow::anyhow!("workstream lease unavailable"))?;
        let record =
            crate::load_workstream_record(root, project, &name)?.context("missing workstream")?;
        ensure!(
            record.version == WORKSTREAM_RECORD_VERSION
                && record.persistence == WorkstreamPersistence::OneOff
                && record.state == WorkstreamState::Archived
                && record.write_mode == WorkstreamWriteMode::ReadOnly
                && record.worktree_ref.is_none()
                && record.cron_binding.is_none()
                && record.rollout_ref == completed.rollout_ref
                && record.last_checkpoint_ref == record.rollout_ref,
            "workstream is no longer eligible for promotion"
        );
        Ok((lease, record))
    })
    .await??;
    record
        .verify_checkpoint(&store.project_key, dir.as_deref())
        .await?;
    let cancellation = cancel.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let _lease = lease;
        let root = &store.projects_root;
        let key = &store.project_key;
        let binding = crate::load_project_binding(root, key)?.context("project unbound")?;
        ensure!(
            binding.version == PROJECT_BINDING_VERSION
                && binding.grant_ref == store.grant_ref
                && !cancellation.is_cancelled(),
            "promotion no longer authorized"
        );
        record.display_name = Some(req.display_name);
        record.state = WorkstreamState::Idle;
        record.persistence = WorkstreamPersistence::Persistent;
        record.updated_at = chrono::Utc::now().to_rfc3339();
        crate::upsert_workstream(root, key, record)?;
        Ok(())
    })
    .await??;
    Ok(true)
}
