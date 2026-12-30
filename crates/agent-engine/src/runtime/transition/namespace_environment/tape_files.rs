//! Tape and assistant-output files under AgentFS `machine/tape` and `io/output`.

use alan_ap::OpenMode;
use anyhow::{Context, Result};
use serde::Serialize;

use super::client::{NamespaceClient, NamespaceFidGuard};

/// Canonical v1 record appended to `machine/tape`.
///
/// This is deliberately small and self-contained so ADR-0027 D1 can later hash
/// each record without depending on file offsets or mutable tape state.
#[derive(Serialize)]
struct TapeRecordV1<'a> {
    version: u16,
    kind: &'static str,
    role: &'a str,
    content: &'a str,
    #[serde(flatten)]
    input_source: Option<alan_agent_protocol::InputOrigin>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_intent: Option<alan_agent_protocol::InputIntent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    submission_id: Option<&'a str>,
    /// Tool-bearing turns can publish progress under the same submission.
    /// This marks terminal model text, not successful input completion.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    final_response: bool,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    related_submission_ids: &'a [String],
}

/// A held GENERATING lease for `machine/tape`.
pub struct NamespaceTapeWriter {
    client: NamespaceClient,
    guard: NamespaceFidGuard,
}

impl NamespaceTapeWriter {
    pub(super) async fn open(client: NamespaceClient, tape_path: &str) -> Result<Self> {
        let fid = client.walk_to(tape_path).await?;
        let guard = client
            .open_guarded_fid(fid, OpenMode::WriteExclusive)
            .await
            .with_context(|| format!("open tape writer for {tape_path}"))?;
        Ok(Self { client, guard })
    }

    pub async fn append_record(
        &self,
        role: &str,
        content: &str,
        submission_id: Option<&str>,
        related_submission_ids: &[String],
    ) -> Result<()> {
        let bytes = tape_record_bytes(
            role,
            content,
            submission_id,
            related_submission_ids,
            None,
            None,
            false,
        )?;
        self.append_bytes(&bytes).await
    }

    pub(crate) async fn append_assistant_response(
        &self,
        content: &str,
        id: Option<&str>,
        related: &[String],
        final_response: bool,
    ) -> Result<()> {
        let bytes = tape_record_bytes(
            "assistant",
            content,
            id,
            related,
            None,
            None,
            final_response,
        )?;
        self.append_bytes(&bytes).await
    }

    async fn append_bytes(&self, bytes: &[u8]) -> Result<()> {
        let written = self
            .client
            .write_at(self.guard.fid(), 0, bytes)
            .await
            .context("append tape record")?;
        anyhow::ensure!(written == bytes.len(), "short Tape record write");
        Ok(())
    }

    /// Append an admitted input with its explicit route, preserving the literal body.
    pub async fn append_input_record(
        &self,
        content: &str,
        id: Option<&str>,
        related: &[String],
        intent: Option<alan_agent_protocol::InputIntent>,
        source: Option<alan_agent_protocol::InputOrigin>,
    ) -> Result<()> {
        let bytes = tape_record_bytes("user", content, id, related, intent, source, false)?;
        self.append_bytes(&bytes).await
    }

    /// A rollback changes the live context even though prior Tape records remain visible.
    pub(crate) async fn append_rollback(&self, turns: u32) -> Result<()> {
        let mut bytes = serde_json::to_vec(&serde_json::json!({
            "version": 1, "kind": "rollback", "turns": turns, "durable": false
        }))?;
        bytes.push(b'\n');
        self.append_bytes(&bytes)
            .await
            .context("publish in-memory rollback boundary")
    }

    pub async fn finish(self) -> Result<()> {
        self.guard.close().await
    }
}

pub(super) async fn write_agent_output(
    client: &NamespaceClient,
    agent_path: &str,
    response: &str,
) -> Result<()> {
    let output_path = format!("{agent_path}/io/output");
    client
        .write_exclusive_document(&output_path, response.as_bytes())
        .await
        .with_context(|| format!("write assistant output to {output_path}"))
}

#[cfg(test)]
pub(super) async fn write_tape_records<'a>(
    client: &NamespaceClient,
    agent_path: &str,
    records: impl IntoIterator<Item = (&'a str, &'a str)>,
    submission_id: Option<&str>,
) -> Result<()> {
    let tape_path = format!("{agent_path}/machine/tape");
    let writer = NamespaceTapeWriter::open(client.clone(), &tape_path).await?;
    for (role, content) in records {
        writer
            .append_record(role, content, submission_id, &[])
            .await?;
    }
    writer.finish().await
}

pub(super) async fn read_current_tape_checkpoint(
    client: &NamespaceClient,
    agent_path: &str,
) -> Result<String> {
    let checkpoint_path = format!("{agent_path}/machine/checkpoints/current");
    let bytes = client
        .read_file(&checkpoint_path)
        .await
        .with_context(|| format!("read current tape checkpoint from {checkpoint_path}"))?;
    let checkpoint = String::from_utf8(bytes).context("current tape checkpoint is not utf8")?;
    Ok(checkpoint.trim().to_string())
}

pub(super) fn tape_record_bytes(
    role: &str,
    content: &str,
    submission_id: Option<&str>,
    related_submission_ids: &[String],
    input_intent: Option<alan_agent_protocol::InputIntent>,
    input_source: Option<alan_agent_protocol::InputOrigin>,
    final_response: bool,
) -> Result<Vec<u8>> {
    let record = TapeRecordV1 {
        version: 1,
        kind: "message",
        role,
        content,
        input_intent,
        input_source,
        final_response,
        submission_id,
        related_submission_ids,
    };
    let mut bytes = serde_json::to_vec(&record).context("serialize tape record")?;
    bytes.push(b'\n');
    Ok(bytes)
}

impl super::NamespaceAgentFiles {
    /// Project recovered dialogue into the fresh process before it accepts input.
    /// These are display records without submission IDs. No input, provider,
    /// command, request or action is dispatched during this projection.
    pub(crate) async fn restore_dialogue(&self, messages: &[crate::tape::Message]) -> Result<()> {
        let client = NamespaceClient::new(self.root.clone());
        let path = format!("{}/machine/tape", self.agent_path);
        if messages.is_empty() || client.stat_path(&path).await?.length != 0 {
            return Ok(());
        }
        let writer = NamespaceTapeWriter::open(client, &path).await?;
        for message in messages {
            let role = if message.is_user() && !message.is_internal_control() {
                "user"
            } else if message.is_assistant() {
                "assistant"
            } else {
                continue;
            };
            let content = message.non_thinking_text_content();
            if !content.trim().is_empty() {
                let (intent, source) = match message {
                    crate::tape::Message::User {
                        input_intent,
                        input_source,
                        ..
                    } => (*input_intent, *input_source),
                    _ => (None, None),
                };
                let bytes = tape_record_bytes(role, &content, None, &[], intent, source, false)?;
                writer.append_bytes(&bytes).await?;
            }
        }
        writer.finish().await
    }
}
