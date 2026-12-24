use std::time::{Duration, Instant};

use alan_agent_protocol::UiActivityState;
use anyhow::{Context, Result};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use super::super::transition::{
    ChildEventWake, ChildEventWatchers, NamespaceAgentFiles, NamespaceProcessFiles,
};

const DISCARD_RETRY_INTERVAL: Duration = Duration::from_millis(100);

pub(super) async fn graceful_stop_child(
    pid: &str,
    agent_files: &NamespaceAgentFiles,
    process_files: &NamespaceProcessFiles,
    cancel: &CancellationToken,
    grace_timeout: Duration,
) {
    if matches!(process_files.read_process_exit_code(pid).await, Ok(Some(_))) {
        return;
    }

    let mut watchers = ChildEventWatchers::spawn(process_files, agent_files, pid);

    if let Err(error) = cancel_pending_child_requests(agent_files).await {
        warn!(pid = %pid, %error, "Failed to cancel pending child requests before interrupt");
    }

    if agent_files.write_machine_ctl("interrupt").await.is_err() {
        // Synthetic unit tests or unmounted /agent/<pid> views cannot accept machine/ctl;
        // fall back immediately to child_cancel instead of burning the full grace window.
        cancel.cancel();
        return;
    }

    let deadline = tokio::time::Instant::now() + grace_timeout;
    let mut last_discard_at: Option<Instant> = None;
    while tokio::time::Instant::now() < deadline && !cancel.is_cancelled() {
        watchers.mark_events_seen();
        if matches!(process_files.read_process_exit_code(pid).await, Ok(Some(_))) {
            return;
        }
        let _ = cancel_pending_child_requests(agent_files).await;
        let mut discard_retry_deadline = None;
        if let Ok(activity) = agent_files.read_ui_activity_snapshot().await
            && activity.state == UiActivityState::Paused
        {
            if last_discard_at.is_none_or(|prev| prev.elapsed() >= DISCARD_RETRY_INTERVAL) {
                let _ = agent_files.write_machine_ctl("queue-v1 discard").await;
                last_discard_at = Some(Instant::now());
            }
            if let Some(last) = last_discard_at {
                let rem = DISCARD_RETRY_INTERVAL.saturating_sub(last.elapsed());
                discard_retry_deadline = Some(tokio::time::Instant::now() + rem);
            }
        }

        tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep_until(deadline) => return,
            wake = watchers.next_wake(), if watchers.has_open_stream() => {
                match wake {
                    ChildEventWake::ProcessExited(Ok(_)) => return,
                    ChildEventWake::ProcessExited(Err(_)) | ChildEventWake::AgentEvents => {}
                    ChildEventWake::StreamsClosed => {
                        if matches!(process_files.read_process_exit_code(pid).await, Ok(Some(_))) {
                            return;
                        }
                        cancel.cancel();
                        return;
                    }
                }
            }
            _ = async {
                match discard_retry_deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {}
        }
    }
}

async fn cancel_pending_child_requests(agent_files: &NamespaceAgentFiles) -> Result<()> {
    let ids = agent_files.request_ids().await?;
    while let Some(req_id) = agent_files.pending_request_id(&ids).await? {
        agent_files
            .cancel_request(&req_id)
            .await
            .with_context(|| format!("cancel child request {req_id}"))?;
    }
    Ok(())
}
