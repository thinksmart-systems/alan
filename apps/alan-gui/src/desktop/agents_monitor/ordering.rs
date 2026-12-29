//! Monitor order. The inspector embeds this same module.
use super::{AgentEntry, AgentState};

impl AgentState {
    pub(crate) fn priority_rank(self) -> u8 {
        match self {
            Self::NeedsYou => 0,
            Self::WaitingPermission => 1,
            Self::Running => 2,
            Self::ExternalActive => 3,
            Self::Held => 4,
            Self::Paused => 5,
            Self::Idle => 6,
            Self::Unknown => 7,
        }
    }
}

/// Stable within both groups. This key also evaluates saved examples.
pub(in crate::desktop) fn promote(personal: bool, unknown: bool) -> bool {
    personal && unknown
}

impl AgentEntry {
    pub(in crate::desktop) fn unknown(&self) -> bool {
        self.effects.as_ref().is_some_and(|set| {
            set.operations()
                .iter()
                .any(|op| op.outcome == alan_agent_protocol::continuity::Outcome::Unknown)
        })
    }

    /// Sorting and inspection must agree even on the final stable tie.
    pub(crate) fn order_against(&self, other: &Self) -> (std::cmp::Ordering, &'static str) {
        use std::cmp::Ordering::Equal;
        let priority =
            promote(other.personal, other.unknown()).cmp(&promote(self.personal, self.unknown()));
        if priority != Equal {
            return (priority, "Unknown Tool effect first");
        }
        self.builtin(other)
    }
    pub(in crate::desktop) fn builtin(&self, other: &Self) -> (std::cmp::Ordering, &'static str) {
        use std::cmp::Ordering::Equal;
        let state = self.state.priority_rank().cmp(&other.state.priority_rank());
        if state != Equal {
            return (state, "Lower state rank first");
        }
        let pending = other.pending_requests.cmp(&self.pending_requests);
        if pending != Equal {
            return (pending, "More pending requests first");
        }
        let label = self.instance_label.cmp(&other.instance_label);
        if label != Equal {
            return (label, "Instance label in text order");
        }
        let path = self.agent_path.cmp(&other.agent_path);
        if path != Equal {
            return (path, "Agent path in text order");
        }
        (Equal, "Equal keys · original order kept")
    }
}
