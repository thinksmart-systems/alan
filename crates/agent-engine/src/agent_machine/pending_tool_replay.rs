//! Durable persistence and recovery for paused file-proposal tool replay batches.
//!
//! Persists a compact `pending_tool_replay_batch_v1` event ONLY for pure file-effect
//! batches (`edit_file` / `write_file`) paused behind a runtime confirmation checkpoint
//! (`tool_escalation` / `effect_replay_confirmation`). Opaque Process-local `McpInbox`
//! entries (`mcpfs-*`) are never persisted and remain strictly fail-closed across Host
//! restarts (protected against duplicate execution by `mcp-effects/<effect_id>.json`).

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{AgentMachine, PendingToolReplayBatch};
use crate::approval::{PendingConfirmation, TASK_BUDGET_CHECKPOINT_TYPE, replays_tool_calls};
use crate::rollout::EventRecord;

/// Rollout event type recording durable pending tool-replay wait transitions.
pub(crate) const PENDING_TOOL_REPLAY_BATCH_EVENT_TYPE: &str = "pending_tool_replay_batch_v1";

/// Compact persisted wait state for a paused file-proposal batch awaiting human confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DurablePendingToolReplay {
    pub(crate) checkpoint: PendingConfirmation,
    pub(crate) batch: PendingToolReplayBatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum PendingToolReplayEventPayload {
    Set {
        checkpoint: PendingConfirmation,
        batch: PendingToolReplayBatch,
    },
    Clear {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkpoint_id: Option<String>,
        reason: String,
    },
}

/// Returns `true` when this paused confirmation batch is eligible for durable file-proposal
/// restart recovery.
pub(crate) fn is_durable_file_replay_batch(
    checkpoint: &PendingConfirmation,
    batch: &PendingToolReplayBatch,
) -> bool {
    replays_tool_calls(&checkpoint.checkpoint_type)
        && checkpoint.checkpoint_type != TASK_BUDGET_CHECKPOINT_TYPE
        && !checkpoint.checkpoint_id.trim().is_empty()
        && !batch.tool_calls.is_empty()
        && batch.tool_calls.iter().all(|call| {
            !crate::runtime::mcp::inbox::is_call(call)
                && matches!(call.name.as_str(), "edit_file" | "write_file")
        })
}

impl AgentMachine {
    /// Persist a durable `pending_tool_replay_batch_v1` event if the paused batch consists
    /// exclusively of file proposals (`edit_file` / `write_file`).
    pub(crate) async fn persist_pending_tool_replay_batch(
        &mut self,
        checkpoint: PendingConfirmation,
        batch: PendingToolReplayBatch,
    ) {
        if !is_durable_file_replay_batch(&checkpoint, &batch) {
            return;
        }
        let wait = DurablePendingToolReplay { checkpoint, batch };
        self.record_event(
            PENDING_TOOL_REPLAY_BATCH_EVENT_TYPE,
            json!({
                "action": "set",
                "checkpoint": wait.checkpoint,
                "batch": wait.batch,
            }),
        );
        self.pending_tool_replay_wait = Some(wait);
        if let Err(error) = self.flush_recorder().await {
            tracing::warn!(%error, "Failed to flush pending_tool_replay_batch_v1 event");
        }
    }

    /// Clear any durable pending tool-replay wait matching `checkpoint_id` (or unconditionally
    /// when `checkpoint_id` is `None`) and record a `Clear` event.
    pub(crate) fn clear_pending_tool_replay_wait(
        &mut self,
        checkpoint_id: Option<&str>,
        reason: &str,
    ) -> bool {
        let matches_wait = self
            .pending_tool_replay_wait
            .as_ref()
            .is_some_and(|wait| checkpoint_id.is_none_or(|id| wait.checkpoint.checkpoint_id == id));
        if !matches_wait {
            return false;
        }
        let cleared_id = self
            .pending_tool_replay_wait
            .take()
            .map(|wait| wait.checkpoint.checkpoint_id);
        self.record_event(
            PENDING_TOOL_REPLAY_BATCH_EVENT_TYPE,
            json!({
                "action": "clear",
                "checkpoint_id": cleared_id,
                "reason": reason,
            }),
        );
        true
    }
}

/// Replay `pending_tool_replay_batch_v1` events in chronological order, validating fail-closed.
pub(crate) fn recover(events: &[EventRecord]) -> Result<Option<DurablePendingToolReplay>> {
    let mut active: Option<DurablePendingToolReplay> = None;
    for event in events
        .iter()
        .filter(|event| event.event_type == PENDING_TOOL_REPLAY_BATCH_EVENT_TYPE)
    {
        let payload: PendingToolReplayEventPayload = serde_json::from_value(event.payload.clone())
            .context("invalid pending_tool_replay_batch_v1 event record")?;
        match payload {
            PendingToolReplayEventPayload::Set { checkpoint, batch } => {
                ensure!(
                    is_durable_file_replay_batch(&checkpoint, &batch),
                    "pending_tool_replay_batch_v1 event contains non-file or invalid tool replay batch"
                );
                active = Some(DurablePendingToolReplay { checkpoint, batch });
            }
            PendingToolReplayEventPayload::Clear { checkpoint_id, .. } => {
                if checkpoint_id.is_none()
                    || active.as_ref().is_some_and(|wait| {
                        Some(wait.checkpoint.checkpoint_id.as_str()) == checkpoint_id.as_deref()
                    })
                {
                    active = None;
                }
            }
        }
    }
    Ok(active)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_machine::NormalizedToolCall;
    use crate::approval::TOOL_ESCALATION_CHECKPOINT_TYPE;

    fn sample_checkpoint(id: &str) -> PendingConfirmation {
        PendingConfirmation {
            checkpoint_id: id.to_string(),
            checkpoint_type: TOOL_ESCALATION_CHECKPOINT_TYPE.to_string(),
            summary: "Approve write_file".to_string(),
            details: json!({"tool_name": "write_file"}),
            options: vec!["approve".to_string(), "reject".to_string()],
        }
    }

    fn file_batch() -> PendingToolReplayBatch {
        PendingToolReplayBatch {
            tool_calls: vec![
                NormalizedToolCall {
                    id: "cm:p:1".to_string(),
                    name: "edit_file".to_string(),
                    arguments: json!({"path": "/mnt/project/a.txt", "old_string": "a", "new_string": "b"}),
                },
                NormalizedToolCall {
                    id: "cm:p:2".to_string(),
                    name: "write_file".to_string(),
                    arguments: json!({"path": "/mnt/project/b.txt", "content": "hi"}),
                },
            ],
            resume_with_generation: true,
        }
    }

    #[test]
    fn recovery_replays_set_clear_and_rejects_mcp_calls() {
        let cp = sample_checkpoint("tool_escalation_cm:p:1");
        let batch = file_batch();
        let set_ev = EventRecord {
            event_type: PENDING_TOOL_REPLAY_BATCH_EVENT_TYPE.to_string(),
            payload: json!({
                "action": "set",
                "checkpoint": cp,
                "batch": batch,
            }),
            timestamp: String::new(),
        };
        let recovered = recover(std::slice::from_ref(&set_ev)).unwrap().unwrap();
        assert_eq!(recovered.checkpoint.checkpoint_id, "tool_escalation_cm:p:1");
        assert_eq!(recovered.batch.tool_calls.len(), 2);

        let clear_ev = EventRecord {
            event_type: PENDING_TOOL_REPLAY_BATCH_EVENT_TYPE.to_string(),
            payload: json!({
                "action": "clear",
                "checkpoint_id": "tool_escalation_cm:p:1",
                "reason": "batch_taken",
            }),
            timestamp: String::new(),
        };
        assert!(recover(&[set_ev, clear_ev]).unwrap().is_none());

        let mcp_batch = PendingToolReplayBatch {
            tool_calls: vec![NormalizedToolCall {
                id: "mcpfs-1234".to_string(),
                name: "mcp_demo_post".to_string(),
                arguments: json!({}),
            }],
            resume_with_generation: true,
        };
        assert!(!is_durable_file_replay_batch(
            &sample_checkpoint("tool_escalation_mcpfs-1234"),
            &mcp_batch
        ));
        let forged = EventRecord {
            event_type: PENDING_TOOL_REPLAY_BATCH_EVENT_TYPE.to_string(),
            payload: json!({
                "action": "set",
                "checkpoint": sample_checkpoint("tool_escalation_mcpfs-1234"),
                "batch": mcp_batch,
            }),
            timestamp: String::new(),
        };
        assert!(recover(&[forged]).is_err());
    }
}
