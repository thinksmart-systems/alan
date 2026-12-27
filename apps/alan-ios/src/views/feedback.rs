//! Compact Home feedback from the last local submission and current transport.
//! Never copy a message body or a raw transport error into the Home list.
use super::{MobileUiState, TapeEntry, TransportState, WorkstreamActivity, WorkstreamSummary};
use crate::ap_model::MessageStatus;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HomeFeedback {
    pub(super) notice: Option<String>,
    pub(super) stale: bool,
    replies: BTreeMap<String, &'static str>,
}

impl MobileUiState {
    pub(crate) fn home_feedback(&self) -> HomeFeedback {
        let stale = !matches!(self.transport_state, TransportState::Connected { .. });
        let notice = self
            .status_banner
            .as_deref()
            .filter(|s| {
                s.starts_with("Not sent") || *s == "Sending…" || (stale && self.last_sync.is_some())
            })
            .map(str::to_owned);
        let replies = self
            .tape_by_agent
            .iter()
            .filter_map(|(path, tape)| {
                let latest = tape.iter().rev().find_map(|entry| match entry {
                    TapeEntry::User { status, .. } => Some(status),
                    _ => None,
                })?;
                let label = match latest {
                    MessageStatus::Waiting {
                        unconfirmed: true, ..
                    }
                    | MessageStatus::Waiting { delayed: true, .. }
                    | MessageStatus::Unknown => "Unconfirmed",
                    MessageStatus::Waiting { .. } => "Waiting",
                    MessageStatus::Failed | MessageStatus::NoModel => "Last request failed",
                    MessageStatus::Cancelled => "Cancelled",
                    MessageStatus::Complete => "Completed",
                };
                Some((path.clone(), label))
            })
            .collect();
        HomeFeedback {
            notice,
            stale,
            replies,
        }
    }
}

impl HomeFeedback {
    pub(crate) fn row_notice(&self, ws: &WorkstreamSummary) -> Option<&'static str> {
        if self.stale {
            return Some("Last known");
        }
        if ws.pending_yield_count > 0 || ws.activity == WorkstreamActivity::Paused {
            return None;
        }
        if ws.no_model {
            return Some("No model");
        }
        if ws.activity == WorkstreamActivity::Running {
            return None;
        }
        self.replies
            .get(&ws.agent_path)
            .copied()
            .or_else(|| (ws.activity == WorkstreamActivity::Unknown).then_some("Status unknown"))
    }
}
