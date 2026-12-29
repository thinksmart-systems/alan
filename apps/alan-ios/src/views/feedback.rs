//! Compact Home feedback from the last local submission and current transport.
//! Never copy a message body or a raw transport error into the Home list.
use super::{MobileUiState, TapeEntry, TransportState, WorkstreamActivity, WorkstreamSummary};
use crate::ap_model::{MessageStatus, TitleSource};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HomeFeedback {
    pub(super) notice: Option<String>,
    pub(super) stale: bool,
    pub(super) hide_root: bool,
    replies: BTreeMap<String, &'static str>,
}

impl MobileUiState {
    // Keep the full snapshot for routing, even if the composer is the only
    // way into an empty Root. Never hide a draft, a receipt or an approval.
    fn hide_idle_root(&self) -> bool {
        let Some(root) = self
            .snapshot
            .workstreams
            .iter()
            .find(|w| w.title_source == TitleSource::Root)
        else {
            return false;
        };
        let path = &root.agent_path;
        matches!(self.transport_state, TransportState::Connected { .. })
            && root.activity == WorkstreamActivity::Idle
            && root.pending_yield_count == 0
            && root.delegation.is_none()
            && root.stream_offset == 0
            && root.new_output_delta.is_empty()
            && self.tape_by_agent.get(path).is_none_or(Vec::is_empty)
            && self.guidance_drafts.get(path).is_none_or(String::is_empty)
            && !self.yield_drafts.keys().any(|(agent, _)| agent == path)
    }

    pub(crate) fn home_has_no_rows(&self) -> bool {
        self.snapshot.workstreams.is_empty()
            || (self.snapshot.workstreams.len() == 1 && self.hide_idle_root())
    }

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
                    MessageStatus::MissedTurn => "Message not delivered",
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
            hide_root: self.hide_idle_root(),
            replies,
        }
    }
}

impl HomeFeedback {
    pub(crate) fn row_notice(&self, ws: &WorkstreamSummary) -> Option<&'static str> {
        if self.stale {
            return Some("Last known");
        }
        if ws.pending_yield_count > 0 {
            return None;
        }
        if ws.activity == WorkstreamActivity::Paused {
            return Some("Paused");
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
