//! Legacy result quoting and independent Tape continuations share source checks.
use super::{
    WORKSTREAM_RECORD_VERSION, WorkstreamPersistence, WorkstreamRecord, WorkstreamState,
    WorkstreamWriteMode, checkpoint::read_revision,
};
use crate::{
    rollout::RolloutItem,
    tape::{ContentPart, Message},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ForkSource {
    pub stream_name: String,
    pub checkpoint_sha256: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tape: bool,
}

impl ForkSource {
    fn check_scope(&self, source: &WorkstreamRecord) -> Result<()> {
        ensure!(
            source.version == WORKSTREAM_RECORD_VERSION
                && source.name == self.stream_name
                && source.persistence == WorkstreamPersistence::Persistent
                && matches!(
                    source.state,
                    WorkstreamState::Idle | WorkstreamState::Running
                )
                && source.write_mode == WorkstreamWriteMode::ReadOnly
                && source.worktree_ref.is_none(),
            "fork source changed"
        );
        Ok(())
    }

    pub(in crate::runtime) fn tape_path(
        &self,
        directory: Option<&Path>,
        source: &WorkstreamRecord,
    ) -> Result<std::path::PathBuf> {
        self.check_scope(source)?;
        ensure!(
            self.tape
                && source
                    .tape_points
                    .iter()
                    .any(|p| p.root == self.checkpoint_sha256),
            "Tape point unavailable"
        );
        crate::rollout::point::path(directory.context("unbound store")?, &self.checkpoint_sha256)
    }

    pub(in crate::runtime) async fn context(
        &self,
        project: &str,
        directory: Option<&Path>,
        source: &WorkstreamRecord,
    ) -> Result<String> {
        self.check_scope(source)?;
        ensure!(
            !self.tape
                && source.last_checkpoint_ref == source.rollout_ref
                && source.checkpoint_sha256() == Some(&self.checkpoint_sha256),
            "fork source changed"
        );
        let (hash, bytes) = read_revision(
            project,
            &self.stream_name,
            directory,
            source.last_checkpoint_ref.as_deref(),
            true,
        )
        .await
        .context("fork checkpoint unavailable or exceeds 32 MiB")?;
        ensure!(hash == self.checkpoint_sha256, "fork checkpoint changed");
        tokio::task::spawn_blocking(move || result_note(&bytes)).await?
    }
}

fn result_note(bytes: &[u8]) -> Result<String> {
    ensure!(bytes.ends_with(b"\n"), "incomplete checkpoint");
    let mut result = None;
    for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        match serde_json::from_slice::<RolloutItem>(line)? {
            RolloutItem::Message(m) => {
                result = match m.message {
                    Some(Message::Assistant {
                        parts,
                        tool_requests,
                    }) if tool_requests.is_empty() => {
                        let text = parts
                            .into_iter()
                            .filter_map(|p| match p {
                                ContentPart::Text { text } => Some(text),
                                _ => None,
                            })
                            .collect::<String>();
                        (!text.trim().is_empty()).then_some(text)
                    }
                    _ => None,
                };
            }
            RolloutItem::Event(e) if e.event_type == "machine_rollback" => result = None,
            RolloutItem::Compacted(_) => result = None,
            _ => {}
        }
    }
    let text = result.context("checkpoint has no final assistant result")?;
    ensure!(
        text.chars().count() <= 4000,
        "fork result exceeds 4,000 characters"
    );
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rollout::{EventRecord, RolloutRecorder};

    #[tokio::test]
    async fn live_fork_quotes_only_the_selected_result() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("child.jsonl");
        let mut bytes = Vec::new();
        let mut append = |message: &Message| {
            let record =
                RolloutItem::Message(RolloutRecorder::message_record_from_tape_message(message));
            serde_json::to_writer(&mut bytes, &record).unwrap();
            bytes.push(b'\n');
        };
        append(&Message::User {
            parts: vec![ContentPart::text("allow_session")],
            input_source: None,
            input_intent: None,
        });
        append(&Message::Assistant {
            parts: vec![
                ContentPart::structured(serde_json::json!({"approval":true})),
                ContentPart::text("visible note"),
            ],
            tool_requests: vec![],
        });
        std::fs::write(&file, &bytes).unwrap();
        let mut row = WorkstreamRecord::new("source", "review", WorkstreamPersistence::Persistent);
        row.last_checkpoint_ref = Some(file.display().to_string());
        row.rollout_ref.clone_from(&row.last_checkpoint_ref);
        let dir = Some(temp.path());
        row.record_checkpoint("a", dir, file.to_str()).await;
        let selection = ForkSource {
            stream_name: "source".into(),
            tape: false,
            checkpoint_sha256: row.checkpoint_sha256().unwrap().into(),
        };
        let original = row.clone();
        assert_eq!(
            selection.context("a", dir, &row).await.unwrap(),
            "visible note"
        );
        assert_eq!(row, original);
        assert!(selection.context("b", dir, &row).await.is_err());
        let rollback = RolloutItem::Event(EventRecord {
            event_type: "machine_rollback".into(),
            payload: serde_json::json!({}),
            timestamp: "now".into(),
        });
        serde_json::to_writer(&mut bytes, &rollback).unwrap();
        bytes.push(b'\n');
        assert!(result_note(&bytes).is_err());
        std::fs::write(&file, &bytes).unwrap();
        assert!(selection.context("a", dir, &row).await.is_err());
    }
}
