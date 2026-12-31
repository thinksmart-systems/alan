use super::AgentMachine;
use crate::rollout::{EventRecord, point};

impl AgentMachine {
    /// Attest to the live context before settlement. A marker alone does
    /// not publish a point. The recorder owner must verify actual coverage.
    pub(crate) fn record_closed_tape(&self) -> anyhow::Result<()> {
        let Some(recorder) = self.recorder.as_ref() else {
            return Ok(());
        };
        if self.has_pending_interaction()
            || self.is_context_tainted()
            || self.has_unknown_effects()
            || self.has_observations
            || self.tape_summary().is_some()
            || !self.pending_delegated_resumes.is_empty()
            || !point::eligible(self.messages())
        {
            return Ok(());
        }
        let context = self
            .context_items()
            .iter()
            .map(|c| [c.id.as_str(), &c.kind, &c.title, &c.content, &c.fingerprint])
            .collect();
        recorder.record_event_item_nowait(EventRecord {
            event_type: point::SEAL.into(),
            payload: point::proof(recorder.rollout_id(), self.messages(), context)?.into(),
            timestamp: chrono::Utc::now().to_rfc3339(),
        })
    }
}

#[cfg(test)]
mod tests;
