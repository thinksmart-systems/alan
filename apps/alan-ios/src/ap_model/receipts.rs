//! Local send feedback, correlated only with the Host's terminal input events.

use super::{MobileApClient, SNAPSHOT_READ_TIMEOUT, TapeEntry, snapshot_read};
use alan_agent_protocol::{UiEvent, UiInputStatus};
use std::collections::BTreeMap;
use tokio::time::{Duration, Instant};

const MAX_EVENT_BYTES: u64 = 64 * 1024;
const NO_BINDING: &str = "No confirmed callable binding; generation input not admitted.";

/// Delivery of a single user input. Neither a successful write nor assistant
/// text from the same agent proves that this particular input succeeded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageStatus {
    Waiting {
        id: String,
        offset: u64,
        started: Instant,
        delayed: bool,
        unconfirmed: bool,
    },
    Complete,
    NoModel,
    Cancelled,
    Failed,
    MissedTurn,
    Unknown,
}

impl MessageStatus {
    pub(crate) fn submitted(id: &str, edge: Option<u64>, unconfirmed: bool) -> Self {
        // A lost write reply may follow a failed preflight stat. Its new,
        // unique submission id can still be matched from the beginning.
        match edge.or_else(|| unconfirmed.then_some(0)) {
            Some(offset) => Self::Waiting {
                id: id.to_owned(),
                offset,
                started: Instant::now(),
                delayed: false,
                unconfirmed,
            },
            None => Self::Unknown,
        }
    }

    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Waiting {
                unconfirmed: true, ..
            } => "Delivery unconfirmed. Check the workstation before sending again.",
            Self::Waiting { delayed: false, .. } => "Waiting for a reply…",
            Self::Waiting { delayed: true, .. } | Self::Unknown => {
                "Reply status unavailable. Check the workstation before sending again."
            }
            Self::Complete => "Completed",
            Self::NoModel => {
                "No model was available. Set up a model on the workstation, then send again."
            }
            Self::Cancelled => "Request cancelled.",
            Self::MissedTurn => "Not delivered to the current turn. Review before sending again.",
            Self::Failed => "Request failed. Check the workstation for details.",
        }
    }

    pub(super) fn retained_bytes(&self) -> usize {
        match self {
            Self::Waiting { id, .. } => id.len(),
            _ => 0,
        }
    }
}

impl MobileApClient {
    /// Capture the stream edge before writing so an immediate rejection is visible.
    /// Older hosts may lack the event stream. Receipt reads never gate a write.
    pub(crate) async fn receipt_edge(&self, agent: &str) -> Option<u64> {
        let path = format!("{agent}/machine/ui/events");
        snapshot_read(self.shell.stat(&path))
            .await
            .ok()?
            .ok()
            .map(|s| s.length)
    }

    pub(crate) async fn refresh_receipts(&self, tapes: &mut BTreeMap<String, Vec<TapeEntry>>) {
        for (agent, tape) in tapes {
            let mut pending: Vec<_> = tape
                .iter_mut()
                .filter_map(|entry| match entry {
                    TapeEntry::User {
                        status: status @ MessageStatus::Waiting { .. },
                        ..
                    } => Some(status),
                    _ => None,
                })
                .collect();
            if pending.is_empty() {
                continue;
            }
            let Some(edge) = self.receipt_edge(agent).await else {
                for state in pending {
                    if let MessageStatus::Waiting { delayed, .. } = state {
                        *delayed = true;
                    }
                }
                continue;
            };
            let mut start = edge;
            for state in &mut pending {
                if let MessageStatus::Waiting {
                    offset,
                    started,
                    delayed,
                    ..
                } = state
                {
                    *delayed = started.elapsed() >= Duration::from_secs(30);
                    if *offset > edge {
                        **state = MessageStatus::Unknown;
                    } else {
                        start = start.min(*offset);
                    }
                }
            }
            if start == edge {
                continue;
            }
            let path = format!("{agent}/machine/ui/events");
            let size = (edge - start).min(MAX_EVENT_BYTES);
            let Ok(Ok(bytes)) = snapshot_read(self.shell.read_range_bounded(
                &path,
                start,
                Some(size),
                MAX_EVENT_BYTES,
                SNAPSHOT_READ_TIMEOUT,
            ))
            .await
            else {
                continue;
            };
            let mut next = start;
            for line in bytes.split_inclusive(|b| *b == b'\n') {
                if !line.ends_with(b"\n") {
                    break;
                }
                next += line.len() as u64;
                let Ok(UiEvent::InputCompleted {
                    submission_ids,
                    status,
                    error,
                }) = serde_json::from_slice(line)
                else {
                    continue;
                };
                for state in &mut pending {
                    if let MessageStatus::Waiting { id, offset, .. } = state
                        && next > *offset
                        && submission_ids.contains(id)
                    {
                        **state = match status {
                            UiInputStatus::Completed => MessageStatus::Complete,
                            UiInputStatus::Cancelled => MessageStatus::Cancelled,
                            UiInputStatus::Failed if error.as_deref() == Some(NO_BINDING) => {
                                MessageStatus::NoModel
                            }
                            UiInputStatus::Failed
                                if submission_ids.len() == 1
                                    && matches!(
                                        error.as_deref(),
                                        Some(
                                            alan_agent_protocol::STEER_AFTER_TURN
                                                | alan_agent_protocol::STEER_WITHOUT_TURN
                                        )
                                    ) =>
                            {
                                MessageStatus::MissedTurn
                            }
                            UiInputStatus::Failed => MessageStatus::Failed,
                        };
                    }
                }
            }
            // Leave a partial JSON line for the next poll. Never advance a
            // later submission backwards, or spin forever on an oversized line.
            for state in pending {
                if let MessageStatus::Waiting { offset, .. } = state {
                    if next == start && size == MAX_EVENT_BYTES && *offset == start {
                        *state = MessageStatus::Unknown;
                    } else {
                        *offset = (*offset).max(next);
                    }
                }
            }
        }
    }
}
