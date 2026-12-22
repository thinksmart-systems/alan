//! One boot's activity, independent of window visibility and selected Agent.

use crate::model::Activity;
use crate::state::{Instance, Link, Store};
use alan_agent_protocol::UiQueueSnapshot;

/// Unified 5-state Agent phase surfaced in the live turn status row and summaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AgentPhase {
    Thinking,
    Working,
    Waiting,
    Done,
    Error,
}

impl AgentPhase {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Thinking => "Thinking",
            Self::Working => "Working",
            Self::Waiting => "Waiting",
            Self::Done => "Done",
            Self::Error => "Error",
        }
    }

    pub(crate) fn is_active(self) -> bool {
        matches!(self, Self::Thinking | Self::Working | Self::Waiting)
    }
}

/// Live bottom status snapshot for the active turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TurnStatus {
    pub phase: AgentPhase,
    pub detail: Option<String>,
    pub elapsed_ms: Option<u64>,
}

#[derive(Default)]
pub(crate) struct Work {
    pub running: usize,
    pub waiting: usize,
    pub partial: bool,
}

impl Work {
    fn observe(
        &mut self,
        state: Activity,
        queue: &UiQueueSnapshot,
        requests: bool,
        complete: bool,
    ) {
        self.partial |= !complete
            || !queue.known
            || state == Activity::Unknown
            || !queue.uncertain_submission_ids.is_empty();
        if state == Activity::Running
            || (state == Activity::Idle
                && !queue.active_submission_ids.is_empty()
                && !requests
                && !queue.paused)
        {
            self.running += 1;
        } else if requests
            || state == Activity::Paused
            || queue.paused
            || queue.deferred
            || !queue.pending_submission_ids.is_empty()
        {
            self.waiting += 1;
        }
    }

    fn needs_confirmation(&self) -> bool {
        self.partial || self.running + self.waiting > 0
    }

    pub fn summary(&self) -> String {
        let mut text = format!("{} running", self.running);
        if self.waiting > 0 {
            text.push_str(&format!(" · {} waiting", self.waiting));
        }
        if self.partial {
            text.push_str(" · status incomplete");
        }
        text
    }
}

pub(crate) fn fresh(t: Option<std::time::Instant>) -> bool {
    t.is_some_and(|t| t.elapsed() <= crate::worker::HEARTBEAT * 3)
}

impl Instance {
    /// /proc reports Process lifetime. Only the Machine and its requests
    /// can tell us whether that Process is working or waiting for the user.
    pub(crate) fn agent_status(&self, path: &str) -> &'static str {
        use crate::components::status_word;
        if self.link != Link::Live || !self.snap_current() {
            return status_word(&self.state_text());
        }
        let snap = &self.snap;
        if snap
            .processes
            .iter()
            .any(|p| p.agent_path == path && p.status == "exited")
        {
            return "exited";
        }
        if snap.agent == path {
            return if fresh(snap.observed) || snap.child_issue.is_some() {
                status_word(&self.state_text())
            } else {
                "unknown"
            };
        }
        if !fresh(snap.peers_observed) {
            return "unknown";
        }
        let Some(peer) = snap.peers.iter().find(|peer| peer.path == path) else {
            return "unknown";
        };
        if !peer.requests.is_empty() {
            "needs you"
        } else if peer.activity == Activity::Idle && !peer.requests_complete {
            "unknown"
        } else {
            status_word(peer.activity.label())
        }
    }

    pub(crate) fn work(&self) -> Work {
        let snap = &self.snap;
        let mut work = Work::default();
        if self.link != Link::Live || !self.snap_current() {
            work.partial = true;
            return work;
        }
        // A missed heartbeat is tolerable. A stalled reader cannot establish idle.
        work.partial = self.writes.iter().any(|w| !w.admitted)
            || !snap.census_complete
            || !fresh(snap.observed)
            || !fresh(snap.peers_observed)
            || snap.processes.len() != snap.peers.len() + 1
            || !snap.processes.iter().all(|p| {
                p.agent_path == snap.agent
                    || snap.peers.iter().any(|peer| peer.path == p.agent_path)
            });
        work.observe(
            snap.activity,
            &snap.queue,
            !snap.requests.is_empty(),
            snap.requests_complete,
        );
        for peer in &snap.peers {
            work.observe(
                peer.activity,
                &peer.queue,
                !peer.requests.is_empty(),
                peer.requests_complete,
            );
        }
        work
    }

    /// Maps the focused Agent's runtime state onto the unified 5-state phase model.
    pub(crate) fn agent_phase(&self, has_live: bool) -> Option<AgentPhase> {
        if matches!(self.link, Link::Lost(_))
            || self.snap.child_issue.is_some()
            || self.snap.notice.as_ref().is_some_and(|n| n.is_error)
        {
            return Some(AgentPhase::Error);
        }
        if self.link != Link::Live || !self.snap_current() {
            return Some(AgentPhase::Thinking);
        }
        let snap = &self.snap;
        if !snap.requests.is_empty() || snap.activity == Activity::Paused || snap.queue.paused {
            return Some(AgentPhase::Waiting);
        }
        let running_tools = snap.actions.iter().filter(|a| a.running()).count();
        let active_turn = snap.activity == Activity::Running
            || has_live
            || !snap.queue.active_submission_ids.is_empty();
        if active_turn {
            if running_tools > 0 {
                return Some(AgentPhase::Working);
            }
            return Some(AgentPhase::Thinking);
        }
        if snap
            .actions
            .iter()
            .rev()
            .find(|a| a.in_current_turn)
            .is_some_and(|a| a.failed())
        {
            return Some(AgentPhase::Error);
        }
        let has_work = !snap.messages.is_empty()
            || !snap.actions.is_empty()
            || snap.telemetry.turns.is_some_and(|n| n > 0);
        has_work.then_some(AgentPhase::Done)
    }

    /// Concise live status line for the bottom of the active turn.
    pub(crate) fn turn_status(&self, has_live: bool) -> Option<TurnStatus> {
        let phase = self.agent_phase(has_live)?;
        let snap = &self.snap;
        let running_actions: Vec<&crate::model::ActionReceipt> =
            snap.actions.iter().filter(|a| a.running()).collect();
        let detail = match phase {
            AgentPhase::Working => {
                if running_actions.len() > 1 {
                    Some(format!("Running {} tools", running_actions.len()))
                } else {
                    running_actions
                        .first()
                        .map(|a| crate::state::preview(&a.title, 48))
                }
            }
            AgentPhase::Thinking => {
                if self.link != Link::Live || !self.snap_current() {
                    Some("Connecting…".into())
                } else if has_live {
                    Some("Responding…".into())
                } else {
                    None
                }
            }
            AgentPhase::Waiting => {
                if !snap.requests.is_empty() {
                    Some("Waiting for your decision".into())
                } else if snap.queue.paused {
                    Some("Queue paused".into())
                } else {
                    Some("Paused".into())
                }
            }
            AgentPhase::Error => snap
                .notice
                .as_ref()
                .filter(|n| n.is_error)
                .map(|n| crate::state::preview(&n.message, 56))
                .or_else(|| {
                    snap.actions
                        .iter()
                        .rev()
                        .find(|a| a.in_current_turn && a.failed())
                        .map(|a| format!("{} failed", crate::state::preview(&a.title, 44)))
                })
                .or_else(|| match &self.link {
                    Link::Lost(_) => Some("Disconnected".into()),
                    _ => None,
                }),
            AgentPhase::Done => None,
        };
        Some(TurnStatus {
            phase,
            detail,
            elapsed_ms: snap.telemetry.elapsed_ms,
        })
    }
}

impl Store {
    pub(crate) fn background_attention(&self) -> Vec<crate::state::Attention> {
        let inline = (!self.stage_obscured()
            && self.stage_tab.get() == crate::state::StageTab::Conversation)
            .then(|| self.focused())
            .flatten();
        self.attention()
            .into_iter()
            .filter(|a| {
                inline
                    .as_ref()
                    .is_none_or(|i| a.key != i.key() || a.agent != i.agent_path())
            })
            .collect()
    }

    pub(crate) fn request_stop(&self, key: &str) {
        if self.quitting.get_untracked() {
            return;
        }
        if self.confirm_quit.get_untracked() {
            return;
        }
        let work = self.instances.with_untracked(|list| {
            list.iter()
                .find(|i| i.managed && i.key() == key)
                .map(Instance::work)
        });
        let Some(work) = work else { return };
        if work.needs_confirmation() {
            self.stop_target.set(Some(key.to_owned()));
            self.confirm_quit.set(true);
        } else {
            self.detach(key);
        }
    }

    pub fn request_quit(&self) {
        if self.quitting.get_untracked() {
            return;
        }
        if self.confirm_quit.get_untracked() {
            if self.stop_target.get_untracked().is_some() {
                nsh_core::element::desktop::cancel_quit_request();
            }
            return;
        }
        self.stop_target.set(None);
        if !self
            .waking_projects
            .with_untracked(std::collections::HashSet::is_empty)
            || self.restoring_inflight.get_untracked() > 0
            || self.instances.with_untracked(|list| {
                list.iter()
                    .any(|i| i.managed && i.work().needs_confirmation())
            })
        {
            self.confirm_quit.set(true);
        } else {
            self.quit_now();
        }
    }

    pub(crate) fn stop_summary(&self) -> String {
        let target = self.stop_target.get();
        self.instances.with(|list| {
            let mut affected: Vec<_> = list.iter()
                .filter(|i| i.managed && target.as_ref().is_none_or(|key| key == i.key()))
                .map(|i| (i, i.work()))
                .collect();
            affected.sort_by_key(|(_, work)| !work.needs_confirmation());
            let mut rows: Vec<_> = affected.iter().take(4).map(|(i, work)| {
                format!("{} · {} · {}", i.label(), i.candidate.short_id(), work.summary())
            }).collect();
            if affected.len() > 4 {
                rows.push(format!("+ {} more hosts", affected.len() - 4));
            }
            let launching = self.waking_projects.with(std::collections::HashSet::len);
            if target.is_none() && launching != 0 {
                rows.push(format!("{launching} starting"));
            }
            if target.is_none() && self.has_ephemeral_managed_host() {
                rows.push("Ephemeral sessions will be discarded and not restored.".into());
            }
            rows.push("Alan will request a checkpoint and stop. Pending inputs may be lost. Terminal sessions keep running.".into());
            rows.join("\n")
        })
    }

    pub(crate) fn cancel_shutdown(&self) {
        self.confirm_quit.set(false);
        if self.stop_target.get_untracked().is_none() {
            self.clear_pending_relaunch();
            nsh_core::element::desktop::cancel_quit_request();
        }
        self.stop_target.set(None);
    }

    pub(crate) fn confirm_shutdown(&self) {
        if !self.confirm_quit.get_untracked() {
            return;
        }
        if let Some(key) = self.stop_target.get_untracked() {
            self.confirm_quit.set(false);
            self.stop_target.set(None);
            if self
                .instances
                .with_untracked(|list| list.iter().any(|i| i.managed && i.key() == key))
            {
                self.detach(&key);
            }
        } else {
            self.quit_now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AgentPhase;
    use crate::{
        agent_bridge::tests::mock_live_instance,
        client::Peer,
        model::{Activity, PendingRequest, ProcessNode},
    };
    #[test]
    fn process_lifetime_cannot_claim_the_child_is_working() {
        let mut i = mock_live_instance("first", "/agent/8", "/agent/8");
        let path = "/agent/9";
        i.snap.processes.push(ProcessNode {
            pid: 9,
            agent_path: path.into(),
            status: "running".into(),
            parent_pid: Some(8),
            title: "Reviewer".into(),
        });
        assert_eq!(i.agent_status(path), "unknown");
        i.snap.peers_observed = Some(std::time::Instant::now());
        i.snap.peers.push(Peer {
            path: path.into(),
            activity: Activity::Idle,
            requests_complete: true,
            ..Default::default()
        });
        assert_eq!(i.agent_status(path), "idle");
        i.snap.peers[0].activity = Activity::Running;
        assert_eq!(i.agent_status(path), "running");
        i.snap.peers[0]
            .requests
            .push(PendingRequest::from_files("r0", "input", "Ready?", ""));
        assert_eq!(i.agent_status(path), "needs you");
        i.snap.peers_observed = Some(std::time::Instant::now() - crate::worker::HEARTBEAT * 4);
        assert_eq!(i.agent_status(path), "unknown");
        i.snap.processes.last_mut().unwrap().status = "exited".into();
        assert_eq!(i.agent_status(path), "exited");
    }

    #[test]
    fn agent_phase_maps_runtime_states_to_five_unified_phases() {
        use crate::model::{ActionReceipt, Message, Role, RuntimeNotice};

        let mut i = mock_live_instance("boot", "/agent/8", "/agent/8");
        i.snap.activity = Activity::Idle;
        assert_eq!(i.agent_phase(false), None);

        // Active turn with no running tools -> Thinking.
        i.snap.activity = Activity::Running;
        assert_eq!(i.agent_phase(false), Some(AgentPhase::Thinking));
        assert_eq!(
            i.turn_status(true).unwrap().detail.as_deref(),
            Some("Responding…")
        );

        // Active turn with running tools -> Working (single and parallel).
        i.snap.actions.push(ActionReceipt::from_files(
            "a1",
            "edit_file",
            "running",
            r#"{"title":"Edit src/lib.rs"}"#,
        ));
        assert_eq!(i.agent_phase(false), Some(AgentPhase::Working));
        assert_eq!(
            i.turn_status(false).unwrap().detail.as_deref(),
            Some("Edit src/lib.rs")
        );
        i.snap.actions.push(ActionReceipt::from_files(
            "a2",
            "bash",
            "running",
            r#"{"title":"cargo test"}"#,
        ));
        assert_eq!(
            i.turn_status(false).unwrap().detail.as_deref(),
            Some("Running 2 tools")
        );

        // Pending approval -> Waiting.
        i.snap.requests.push(PendingRequest::from_files(
            "r1",
            "confirmation",
            "Allow edit?",
            "",
        ));
        assert_eq!(i.agent_phase(false), Some(AgentPhase::Waiting));
        i.snap.requests.clear();

        // Completed work -> Done.
        i.snap.activity = Activity::Idle;
        i.snap.actions.clear();
        i.snap.messages.push(Message {
            source: None,
            command_id: None,
            output: None,
            role: Role::Assistant,
            text: "Done".into(),
        });
        assert_eq!(i.agent_phase(false), Some(AgentPhase::Done));

        // Runtime error notice -> Error.
        i.snap.notice = Some(RuntimeNotice {
            kind: "error",
            message: "Provider timeout".into(),
            is_error: true,
        });
        assert_eq!(i.agent_phase(false), Some(AgentPhase::Error));
        assert_eq!(
            i.turn_status(false).unwrap().detail.as_deref(),
            Some("Provider timeout")
        );
    }
}
