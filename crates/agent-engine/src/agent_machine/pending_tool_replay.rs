//! Durable persistence and recovery for paused file-proposal tool replay batches.
//!
//! Persists a compact `pending_tool_replay_batch_v1` event ONLY for pure file-effect
//! batches (`edit_file` / `write_file`) paused behind a runtime confirmation checkpoint
//! (`tool_escalation` / `effect_replay_confirmation`). Opaque Process-local `McpInbox`
//! entries (`mcpfs-*`) are never persisted and remain strictly fail-closed across Host
//! restarts (protected against duplicate execution by `mcp-effects/<effect_id>.json`).
//!
//! Executable proposal arguments (`content`, `old_string`, `new_string`) are stored in a
//! protected, owner-only (`0600`) sibling payload file under `<rollouts_dir>/.replay-payloads/`
//! referenced by ID + SHA-256 digest, while the rollout JSONL event records only a
//! secret-redacted evidence copy so locally read credentials are never written to rollout
//! transcripts and resumed edits are never corrupted by redaction.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use super::{AgentMachine, NormalizedToolCall, PendingToolReplayBatch};
use crate::approval::{PendingConfirmation, TASK_BUDGET_CHECKPOINT_TYPE, replays_tool_calls};
use crate::rollout::EventRecord;

/// Rollout event type recording durable pending tool-replay wait transitions.
pub(crate) const PENDING_TOOL_REPLAY_BATCH_EVENT_TYPE: &str = "pending_tool_replay_batch_v1";

const REPLAY_PAYLOAD_DIR_NAME: &str = ".replay-payloads";
const MAX_REPLAY_PAYLOAD_BYTES: u64 = 16 * 1024 * 1024;

/// Content-addressed reference to a protected execution-payload file stored outside the rollout JSONL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplayPayloadRef {
    id: String,
    sha256: String,
}

/// Compact persisted wait state for a paused file-proposal batch awaiting human confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DurablePendingToolReplay {
    pub(crate) checkpoint: PendingConfirmation,
    pub(crate) batch: PendingToolReplayBatch,
    #[serde(skip)]
    payload_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum PendingToolReplayEventPayload {
    Set {
        checkpoint: PendingConfirmation,
        batch: PendingToolReplayBatch,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload_ref: Option<ReplayPayloadRef>,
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

fn redact_evidence_value(value: &serde_json::Value) -> serde_json::Value {
    fn scrub_tokens(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::String(text) => {
                *text = crate::evidence::redact_secret_tokens(text);
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    scrub_tokens(item);
                }
            }
            serde_json::Value::Object(map) => {
                for item in map.values_mut() {
                    scrub_tokens(item);
                }
            }
            _ => {}
        }
    }
    let mut redacted = crate::evidence::redact_evidence_payload(value);
    scrub_tokens(&mut redacted);
    redacted
}

fn redacted_evidence_checkpoint(checkpoint: &PendingConfirmation) -> PendingConfirmation {
    let mut redacted = checkpoint.clone();
    redacted.details = redact_evidence_value(&checkpoint.details);
    redacted
}

fn redacted_evidence_batch(batch: &PendingToolReplayBatch) -> PendingToolReplayBatch {
    PendingToolReplayBatch {
        tool_calls: batch
            .tool_calls
            .iter()
            .map(|call| NormalizedToolCall {
                id: call.id.clone(),
                name: call.name.clone(),
                arguments: redact_evidence_value(&call.arguments),
            })
            .collect(),
        resume_with_generation: batch.resume_with_generation,
    }
}

fn is_valid_hex_id(value: &str, expected_len: usize) -> bool {
    value.len() == expected_len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn payload_store_dir(rollout_dir: &Path) -> PathBuf {
    rollout_dir.join(REPLAY_PAYLOAD_DIR_NAME)
}

fn write_protected_payload(
    rollout_dir: &Path,
    batch: &PendingToolReplayBatch,
) -> Result<(ReplayPayloadRef, PathBuf)> {
    let dir = payload_store_dir(rollout_dir);
    match fs::create_dir(&dir) {
        Ok(()) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    ensure!(
        fs::symlink_metadata(&dir)?.is_dir(),
        "replay payload store must be a directory"
    );
    let bytes = serde_json::to_vec(batch).context("serialize executable replay batch")?;
    ensure!(
        (bytes.len() as u64) <= MAX_REPLAY_PAYLOAD_BYTES,
        "executable replay batch exceeds size limit"
    );
    let sha256 = hex::encode(Sha256::digest(&bytes));
    let id = uuid::Uuid::new_v4().simple().to_string();
    let target = dir.join(format!("{id}.json"));

    let mut temp = NamedTempFile::new_in(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(&target)
        .map_err(|error| anyhow::anyhow!("persist protected replay payload: {}", error.error))?;

    Ok((ReplayPayloadRef { id, sha256 }, target))
}

fn read_protected_payload(
    rollout_dir: &Path,
    payload_ref: &ReplayPayloadRef,
) -> Result<PendingToolReplayBatch> {
    ensure!(
        is_valid_hex_id(&payload_ref.id, 32),
        "invalid replay payload id"
    );
    ensure!(
        is_valid_hex_id(&payload_ref.sha256, 64),
        "invalid replay payload sha256"
    );
    let dir = payload_store_dir(rollout_dir);
    ensure!(
        fs::symlink_metadata(&dir)
            .context("missing replay payload store")?
            .is_dir(),
        "replay payload store must be a directory"
    );
    let path = dir.join(format!("{}.json", payload_ref.id));
    let meta = fs::symlink_metadata(&path).context("missing protected replay payload")?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_REPLAY_PAYLOAD_BYTES,
        "invalid protected replay payload metadata"
    );
    let mut opts = File::options();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let mut bytes = Vec::new();
    opts.open(&path)?
        .take(MAX_REPLAY_PAYLOAD_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        (bytes.len() as u64) <= MAX_REPLAY_PAYLOAD_BYTES,
        "protected replay payload exceeds size limit"
    );
    let actual_sha256 = hex::encode(Sha256::digest(&bytes));
    ensure!(
        actual_sha256 == payload_ref.sha256,
        "protected replay payload sha256 mismatch"
    );
    let batch: PendingToolReplayBatch =
        serde_json::from_slice(&bytes).context("corrupt protected replay payload")?;
    Ok(batch)
}

fn remove_protected_payload_best_effort(path: Option<PathBuf>) {
    if let Some(path) = path
        && let Err(error) = fs::remove_file(&path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(
            path = %path.display(),
            %error,
            "Failed to remove protected replay payload file"
        );
    }
}

impl AgentMachine {
    pub(crate) fn retire_replay_payload_path(&self, path: Option<PathBuf>) {
        let Some(path) = path else {
            return;
        };
        if self.recorder.is_some() {
            self.retired_replay_payloads
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(path);
        } else {
            remove_protected_payload_best_effort(Some(path));
        }
    }

    pub(crate) fn cleanup_retired_replay_payloads(&self) {
        let paths = {
            let mut guard = self
                .retired_replay_payloads
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *guard)
        };
        for path in paths {
            remove_protected_payload_best_effort(Some(path));
        }
    }

    /// Persist a durable `pending_tool_replay_batch_v1` event if the paused batch consists
    /// exclusively of file proposals (`edit_file` / `write_file`).
    ///
    /// Writes unredacted executable arguments to a protected (`0600`) payload file beside
    /// the rollout and records only a secret-redacted evidence copy plus a content-addressed
    /// `payload_ref` in the rollout JSONL. Any replaced payload file is retired and unlinked
    /// strictly after the replacement `Set` event is durably flushed.
    pub(crate) async fn persist_pending_tool_replay_batch(
        &mut self,
        checkpoint: PendingConfirmation,
        batch: PendingToolReplayBatch,
    ) {
        if !is_durable_file_replay_batch(&checkpoint, &batch) {
            return;
        }
        let rollout_dir = self
            .rollout_path()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf);
        let (payload_ref, payload_path) = match rollout_dir {
            Some(dir) => match write_protected_payload(&dir, &batch) {
                Ok((payload_ref, payload_path)) => (Some(payload_ref), Some(payload_path)),
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "Failed to write protected replay payload; skipping durable replay wait"
                    );
                    return;
                }
            },
            None => (None, None),
        };
        let evidence_checkpoint = redacted_evidence_checkpoint(&checkpoint);
        let evidence_batch = redacted_evidence_batch(&batch);
        let mut event_payload = json!({
            "action": "set",
            "checkpoint": evidence_checkpoint,
            "batch": evidence_batch,
        });
        if let Some(payload_ref) = payload_ref
            && let Ok(value) = serde_json::to_value(payload_ref)
        {
            event_payload["payload_ref"] = value;
        }
        self.record_event(PENDING_TOOL_REPLAY_BATCH_EVENT_TYPE, event_payload);
        let previous = self
            .pending_tool_replay_wait
            .replace(DurablePendingToolReplay {
                checkpoint,
                batch,
                payload_path,
            });
        self.retire_replay_payload_path(previous.and_then(|wait| wait.payload_path));
        if let Err(error) = self.flush_recorder().await {
            tracing::warn!(%error, "Failed to flush pending_tool_replay_batch_v1 event");
        }
    }

    /// Clear any durable pending tool-replay wait matching `checkpoint_id` (or unconditionally
    /// when `checkpoint_id` is `None`) and record a `Clear` event.
    ///
    /// When a rollout recorder is attached, the protected payload file is retired and unlinked
    /// only after `flush_recorder()` durably acknowledges the `Clear` event.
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
        let taken = self.pending_tool_replay_wait.take();
        let cleared_id = taken
            .as_ref()
            .map(|wait| wait.checkpoint.checkpoint_id.clone());
        self.record_event(
            PENDING_TOOL_REPLAY_BATCH_EVENT_TYPE,
            json!({
                "action": "clear",
                "checkpoint_id": cleared_id,
                "reason": reason,
            }),
        );
        self.retire_replay_payload_path(taken.and_then(|wait| wait.payload_path));
        true
    }
}

/// Replay `pending_tool_replay_batch_v1` events in chronological order, validating fail-closed
/// and resolving the final active wait's protected execution payload when referenced.
pub(crate) fn recover(
    events: &[EventRecord],
    rollout_dir: Option<&Path>,
) -> Result<Option<DurablePendingToolReplay>> {
    struct ActiveEntry {
        checkpoint: PendingConfirmation,
        evidence_batch: PendingToolReplayBatch,
        payload_ref: Option<ReplayPayloadRef>,
    }

    let mut active: Option<ActiveEntry> = None;
    for event in events
        .iter()
        .filter(|event| event.event_type == PENDING_TOOL_REPLAY_BATCH_EVENT_TYPE)
    {
        let payload: PendingToolReplayEventPayload = serde_json::from_value(event.payload.clone())
            .context("invalid pending_tool_replay_batch_v1 event record")?;
        match payload {
            PendingToolReplayEventPayload::Set {
                checkpoint,
                batch,
                payload_ref,
            } => {
                ensure!(
                    is_durable_file_replay_batch(&checkpoint, &batch),
                    "pending_tool_replay_batch_v1 event contains non-file or invalid tool replay batch"
                );
                active = Some(ActiveEntry {
                    checkpoint,
                    evidence_batch: batch,
                    payload_ref,
                });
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

    let Some(entry) = active else {
        return Ok(None);
    };
    let batch = match entry.payload_ref {
        Some(ref_info) => {
            let Some(dir) = rollout_dir else {
                bail!("pending_tool_replay_batch_v1 requires rollout directory for payload_ref");
            };
            let exec_batch = read_protected_payload(dir, &ref_info)?;
            ensure!(
                is_durable_file_replay_batch(&entry.checkpoint, &exec_batch)
                    && exec_batch.resume_with_generation
                        == entry.evidence_batch.resume_with_generation
                    && exec_batch.tool_calls.len() == entry.evidence_batch.tool_calls.len()
                    && exec_batch
                        .tool_calls
                        .iter()
                        .zip(&entry.evidence_batch.tool_calls)
                        .all(|(exec, ev)| exec.id == ev.id && exec.name == ev.name),
                "protected replay payload does not match rollout evidence batch"
            );
            exec_batch
        }
        None => entry.evidence_batch,
    };

    // Recovered waits borrow the source rollout's protected payload read-only: the source
    // rollout remains immutable history referencing `payload_ref`, so clearing or replacing
    // the wait in a resumed rollout must never delete the source rollout's payload file.
    Ok(Some(DurablePendingToolReplay {
        checkpoint: entry.checkpoint,
        batch,
        payload_path: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let recovered = recover(std::slice::from_ref(&set_ev), None)
            .unwrap()
            .unwrap();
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
        assert!(recover(&[set_ev, clear_ev], None).unwrap().is_none());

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
        assert!(recover(&[forged], None).is_err());
    }

    #[tokio::test]
    async fn persisted_replay_redacts_rollout_jsonl_and_recovers_exact_protected_payload() {
        let dir = tempfile::tempdir().unwrap();
        let secret = "sk-replaysecret0123456789";
        let mut machine = AgentMachine::new_with_recorder_in_dir("/proc/1", "mock", dir.path())
            .await
            .unwrap();
        let rollout_path = machine.rollout_path().unwrap().clone();

        let cp = sample_checkpoint("tool_escalation_cm:p:1");
        let batch = PendingToolReplayBatch {
            tool_calls: vec![NormalizedToolCall {
                id: "cm:p:1".to_string(),
                name: "edit_file".to_string(),
                arguments: json!({
                    "path": "/mnt/project/secret.txt",
                    "old_string": format!("bare {secret}"),
                    "new_string": "bare updated",
                }),
            }],
            resume_with_generation: true,
        };
        machine.persist_pending_tool_replay_batch(cp, batch).await;
        let payload_file = machine
            .pending_tool_replay_wait
            .as_ref()
            .and_then(|wait| wait.payload_path.clone())
            .expect("protected payload file must be recorded");
        assert!(payload_file.is_file());

        // Rollout JSONL must NEVER contain the raw secret token.
        let rollout_text = fs::read_to_string(&rollout_path).unwrap();
        assert!(
            !rollout_text.contains(secret),
            "rollout JSONL leaked raw secret: {rollout_text}"
        );
        assert!(
            rollout_text.contains("[REDACTED"),
            "rollout JSONL must contain redacted evidence copy"
        );

        // Recovery must restore the exact unredacted executable batch from the protected store.
        let mut recovered =
            AgentMachine::load_from_rollout_in_dir(&rollout_path, "/proc/2", "mock", dir.path())
                .await
                .unwrap();
        let wait = recovered
            .pending_tool_replay_wait
            .as_ref()
            .expect("recovered pending replay wait");
        assert_eq!(
            wait.batch.tool_calls[0].arguments["old_string"],
            format!("bare {secret}")
        );

        // Tampering with the protected payload file must fail closed on recovery.
        let saved_bytes = fs::read(&payload_file).unwrap();
        fs::write(&payload_file, b"{}").unwrap();
        assert!(
            AgentMachine::load_from_rollout_in_dir(&rollout_path, "/proc/3", "mock", dir.path())
                .await
                .is_err(),
            "tampered protected replay payload must fail closed"
        );
        fs::write(&payload_file, saved_bytes).unwrap();

        // Clearing the wait in a resumed rollout records `Clear` in the resumed rollout while
        // retaining the source rollout's protected payload so explicit resume of the source
        // rollout continues to succeed.
        let recovered_rollout_path = recovered.rollout_path().unwrap().clone();
        assert!(
            recovered.clear_pending_tool_replay_wait(Some("tool_escalation_cm:p:1"), "batch_taken")
        );
        recovered.flush_recorder().await.unwrap();
        assert!(
            payload_file.exists(),
            "resumed rollout clear must retain protected payload referenced by immutable source rollout"
        );
        let reloaded_resumed = AgentMachine::load_from_rollout_in_dir(
            &recovered_rollout_path,
            "/proc/4",
            "mock",
            dir.path(),
        )
        .await
        .unwrap();
        assert!(reloaded_resumed.pending_tool_replay_wait.is_none());

        let reloaded_source =
            AgentMachine::load_from_rollout_in_dir(&rollout_path, "/proc/5", "mock", dir.path())
                .await
                .unwrap();
        assert_eq!(
            reloaded_source
                .pending_tool_replay_wait
                .as_ref()
                .expect("source rollout must remain recoverable after resumed rollout clears")
                .batch
                .tool_calls[0]
                .arguments["old_string"],
            format!("bare {secret}")
        );

        // Clearing a wait owned by the current rollout retains its payload until `flush_recorder()`
        // durably acknowledges the `Clear` event, then deletes it.
        let owned_cp = sample_checkpoint("tool_escalation_cm:p:2");
        let owned_batch = PendingToolReplayBatch {
            tool_calls: vec![NormalizedToolCall {
                id: "cm:p:2".to_string(),
                name: "write_file".to_string(),
                arguments: json!({
                    "path": "/mnt/project/owned.txt",
                    "content": format!("owned {secret}"),
                }),
            }],
            resume_with_generation: true,
        };
        recovered
            .persist_pending_tool_replay_batch(owned_cp, owned_batch)
            .await;
        let owned_payload_file = recovered
            .pending_tool_replay_wait
            .as_ref()
            .and_then(|wait| wait.payload_path.clone())
            .expect("owned protected payload file must be recorded");
        assert!(owned_payload_file.is_file());
        assert!(
            recovered.clear_pending_tool_replay_wait(Some("tool_escalation_cm:p:2"), "batch_taken")
        );
        assert!(
            owned_payload_file.exists(),
            "owned protected payload file must remain until Clear event is durably flushed"
        );
        recovered.flush_recorder().await.unwrap();
        assert!(
            !owned_payload_file.exists(),
            "flushing owned Clear event must delete its protected payload file"
        );
    }
}
