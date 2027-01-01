//! Keep the deciding branch and a bounded description of its inputs together.
//! No request bodies, messages or submission IDs are needed here.
use super::{Activity, AgentEntry, AgentState, UiQueueSnapshot};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Evidence {
    pub(super) observation: &'static str,
    pub(super) activity: Activity,
    pub(in crate::desktop) complete: bool,
    pub(super) reason: &'static str,
    pub(super) queue: Option<Queue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Queue {
    revision: u64,
    active: usize,
    pending: usize,
    uncertain: usize,
    paused: bool,
    deferred: bool,
}

impl From<&UiQueueSnapshot> for Queue {
    fn from(q: &UiQueueSnapshot) -> Self {
        Self {
            revision: q.revision,
            active: q.active_submission_ids.len(),
            pending: q.pending_submission_ids.len(),
            uncertain: q.uncertain_submission_ids.len(),
            paused: q.paused,
            deferred: q.deferred,
        }
    }
}

pub(super) fn classify_state(
    activity: Activity,
    queue: Option<&UiQueueSnapshot>,
    pending: usize,
    complete: bool,
    delegation: Option<(&'static str, u64)>,
    fresh: bool,
) -> (AgentState, &'static str) {
    use AgentState::*;
    // "grant" is an available owner action on a read-only connection.
    // Only a live request requires a decision.
    if !fresh {
        (Unknown, "No usable observation")
    } else if pending > 0 {
        (NeedsYou, "Pending request observed")
    } else if activity == Activity::Running {
        (Running, "Machine reports running")
    } else if queue.is_some_and(|q| !q.active_submission_ids.is_empty() && !q.paused) {
        (Running, "Active submission on an unpaused queue")
    } else if matches!(delegation, Some(("handback", _))) {
        (Held, "Client writes revoked")
    } else if activity == Activity::Paused {
        (Paused, "Machine reports paused")
    } else if queue.is_some_and(|q| q.paused) {
        (Paused, "Queue paused")
    } else if matches!(delegation, Some(("takeover", _))) {
        (ExternalActive, "Client writes allowed")
    } else if activity == Activity::Idle && complete {
        (Idle, "Idle with no requests in a complete list")
    } else if !complete {
        (Unknown, "Incomplete request list")
    } else {
        (Unknown, "Activity unavailable")
    }
}

impl AgentEntry {
    pub(crate) fn state_evidence(&self) -> String {
        let e = &self.evidence;
        let coverage = if e.complete { "complete" } else { "incomplete" };
        let mut text = format!(
            "{}\n{} · activity {:?}\nRequests · {coverage} · {} observed",
            e.reason, e.observation, e.activity, self.pending_requests
        );
        if let Some(request) = &self.first_request {
            let id = &request.id;
            text.push_str(&format!("\nFirst request · {id}"));
        }
        if let Some((state, rev)) = self.delegation {
            let status = match state {
                "grant" => "read-only",
                "takeover" => "allowed",
                "handback" => "revoked",
                _ => "unknown",
            };
            text.push_str(&format!("\nClient access · {status} · revision {rev}"));
        }
        match &e.queue {
            None => text.push_str("\nQueue unavailable"),
            Some(q) => text.push_str(&format!(
                "\nQueue revision {} · {} active · {} pending · {} uncertain · paused {} · deferred {}",
                q.revision, q.active, q.pending, q.uncertain, q.paused, q.deferred,
            )),
        }
        text
    }
}
