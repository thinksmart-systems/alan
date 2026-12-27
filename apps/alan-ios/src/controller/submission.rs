//! Reconcile the write acknowledgement separately from the task result.
use super::{AlanIosController, MessageStatus, TapeEntry};
use crate::ap_model::UnconfirmedInput;
use anyhow::Result;

impl AlanIosController {
    // Briefly poll faster for replies to this phone's own messages.
    // Never accelerate idle hosts or let a missing receipt keep this active.
    pub(crate) fn awaiting_recent_reply(&self) -> bool {
        self.is_connected()
            && self.tape_by_agent.values().any(|tape| {
                tape.iter().rev().any(|entry| {
                    matches!(entry,
                        TapeEntry::User { status: MessageStatus::Waiting { started, .. }, .. }
                            if started.elapsed() < std::time::Duration::from_secs(15)
                    )
                })
            })
    }

    // Once a write may have committed, move the text out of the composer
    // and track the original submission. Retain drafts on definite rejection.
    pub(super) fn record_submission(
        &mut self,
        agent: &str,
        text: &str,
        edge: Option<u64>,
        result: Result<String>,
    ) -> Result<String> {
        let (id, unconfirmed) = match result {
            Ok(id) => (id, false),
            Err(err) => {
                let Some(input) = err.downcast_ref::<UnconfirmedInput>() else {
                    return Err(err);
                };
                self.queue_reconnect();
                (input.0.clone(), true)
            }
        };
        let status = MessageStatus::submitted(&id, edge, unconfirmed);
        self.push_tape_entry(
            agent,
            TapeEntry::User {
                status,
                text: text.trim().to_string(),
            },
        );
        if !unconfirmed {
            self.last_status = edge
                .is_none()
                .then(|| "Dispatched · reply status unavailable".to_owned());
        }
        Ok(id)
    }
}
