//! One boot's activity, independent of window visibility and selected Agent.

use crate::model::Activity;
use crate::state::{Instance, Link, Store};
use alan_agent_protocol::UiQueueSnapshot;

/// Unified 5-state Agent phase surfaced in live turn status and handoff summaries.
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
    /// On read failure the client uses the focused path as a display fallback.
    /// Only a verified current Root can aggregate its peers.
    pub(crate) fn focused_root(&self) -> bool {
        self.link == Link::Live
            && self.snap_current()
            && self.snap.root_known
            && self.snap.agent == self.snap.root_agent
            && self.snap.child_issue.is_none()
            && fresh(self.snap.observed)
    }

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
            || snap.processes.len() != snap.siblings().count() + 1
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
        for peer in snap.siblings() {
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
        let running_tools = snap
            .actions
            .iter()
            .filter(|a| a.running_in_current_turn())
            .count();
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
}

impl Store {
    /// Follow live parent links to a known launch. An unrelated session, a
    /// revoked project binding or a cycle cannot borrow Personal's identity.
    pub(crate) fn root_peer_label(&self, i: &Instance, path: &str) -> Option<String> {
        if !i.focused_root() || !fresh(i.snap.peers_observed) {
            return None;
        }
        let mut node = i.snap.processes.iter().find(|p| p.agent_path == path)?;
        let mut visited = std::collections::HashSet::new();
        while node.status == "running" && visited.insert(node.pid) {
            if self.is_ephemeral_scoped_agent(i.key(), &node.agent_path) {
                return None;
            }
            if let Some(label) = self.scoped_workstreams.with(|scopes| {
                let origin = scopes
                    .iter()
                    .find(|s| s.boot == i.key() && s.agent == node.agent_path)?;
                Some(self.projects.with(|projects| {
                    let project = origin.project(projects)?;
                    Some(project.decision_label(projects))
                }))
            }) {
                return label;
            }
            let peer = i.snap.siblings().find(|p| p.path == node.agent_path);
            if let Some((key, dir)) = peer.and_then(|p| p.pending_origin.as_ref()) {
                return self.projects.with(|ps| {
                    crate::client::ProjectStart::bound_project(key, dir, ps)
                        .map(|p| p.decision_label(ps))
                });
            }
            let pid = node.parent_pid?;
            if format!("/agent/{pid}") == i.snap.root_agent {
                return Some(match node.title.trim() {
                    "" | "Subagent" | "Process" | "Agent" => format!("Agent #{}", node.pid),
                    title => crate::state::preview(title, 32),
                });
            }
            node = i.snap.processes.iter().find(|p| p.pid == pid)?;
        }
        None
    }

    // Monitor covers all sessions. Only explain missing bindings for durable
    // sessions launched here, without disclosing another process's prompt.
    pub(crate) fn unverified_project_pending(&self) -> bool {
        self.with_focused(|i| {
            i.focused_root()
                && fresh(i.snap.peers_observed)
                && i.snap.siblings().any(|p| {
                    !p.requests.is_empty()
                        && !self.is_ephemeral_scoped_agent(i.key(), &p.path)
                        && self.scoped_workstreams.with(|list| {
                            list.iter().any(|s| {
                                s.boot == i.key()
                                    && s.agent == p.path
                                    && self.projects.with(|ps| s.project(ps).is_none())
                            })
                        })
                })
        })
        .unwrap_or(false)
    }

    /// A successful write acknowledges delivery only. Show the project's reply
    /// only once the original input has settled and Tape identifies its author.
    pub(crate) fn live_replies(&self) -> Vec<(crate::submissions::ReplyKey, String)> {
        self.with_focused(|i| {
            self.answered.with(|ids| {
                ids.iter()
                    .filter_map(|id @ (key, agent, input)| {
                        if i.key() != key || !self.completed_input(id) {
                            return None;
                        }
                        let label = self.root_peer_label(i, agent)?;
                        let peer = i.snap.siblings().find(|p| &p.path == agent)?;
                        let reply = peer.settled_reply(input)?;
                        Some((
                            id.clone(),
                            format!("{label} · {agent}  {}", crate::state::preview(reply, 180)),
                        ))
                    })
                    .collect()
            })
        })
        .unwrap_or_default()
    }

    /// Pending decisions surfaced inline in the focused Conversation shelf.
    ///
    /// When focused on Root, aggregates both Root and live child Workstream
    /// requests on the same boot so operators can answer every child in place
    /// without switching tiles. Focused agent requests sort ahead of children.
    pub(crate) fn inline_attention(&self) -> Vec<crate::state::Attention> {
        if self.stage_obscured() || self.stage_tab.get() != crate::state::StageTab::Conversation {
            return Vec::new();
        }
        self.with_focused(|i| {
            let mut seen = std::collections::HashSet::new();
            let mut items = crate::state::collect_attention(std::slice::from_ref(i));
            items.retain(|a| {
                seen.insert(a.identity())
                    && (a.agent == i.snap.agent
                        || (a.request.review.as_ref().is_some_and(|t| !t.is_empty())
                            && self.root_peer_label(i, &a.agent).is_some()))
            });
            items.sort_by_key(|a| a.agent != i.snap.agent);
            items
        })
        .unwrap_or_default()
    }

    /// Active `(index, total, attention)` for the single-card inline shelf pager.
    pub(crate) fn current_inline_attention(
        &self,
    ) -> Option<(usize, usize, crate::state::Attention)> {
        let list = self.inline_attention();
        let len = list.len();
        if len == 0 {
            return None;
        }
        let idx = self.yield_selection.with(|selected| match selected {
            Some(shown) => list.iter().position(|a| a == shown),
            None => Some(0),
        })?;
        list.into_iter().nth(idx).map(|att| (idx, len, att))
    }

    pub(crate) fn step_inline_attention(&self, offset: isize) {
        let list = self.inline_attention();
        let len = list.len();
        if len <= 1 {
            return;
        }
        let current = self
            .yield_selection
            .with_untracked(|selected| {
                selected
                    .as_ref()
                    .and_then(|shown| list.iter().position(|a| a == shown))
            })
            .unwrap_or(0);
        let next = (current as isize + offset).rem_euclid(len as isize) as usize;
        if let Some(att) = list.get(next) {
            self.select_yield(att);
        }
    }

    #[cfg(test)]
    pub(crate) fn background_attention(&self) -> Vec<crate::state::Attention> {
        let inline_ids: std::collections::HashSet<String> = self
            .inline_attention()
            .into_iter()
            .map(|a| a.identity())
            .collect();
        self.attention()
            .into_iter()
            .filter(|a| !inline_ids.contains(&a.identity()))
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
            || (self.owns_canonical_host() && self.remote.with_untracked(|r| r.status.enabled))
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
            if target.is_none()
                && self.owns_canonical_host()
                && self.remote.with(|r| r.status.enabled)
            {
                rows.push(
                    "Remote Reachability is active; quitting will stop incoming remote access."
                        .into(),
                );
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
    use super::{AgentPhase, Instance, Store};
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
        assert_eq!(i.agent_phase(true), Some(AgentPhase::Thinking));

        // Active turn with running tools -> Working (single and parallel).
        i.snap.actions.push(ActionReceipt::from_files(
            "a1",
            "edit_file",
            "running",
            r#"{"title":"Edit src/lib.rs"}"#,
        ));
        assert_eq!(i.agent_phase(false), Some(AgentPhase::Working));
        i.snap.actions[0].in_current_turn = false;
        assert_eq!(i.agent_phase(false), Some(AgentPhase::Thinking));
        i.snap.actions[0].in_current_turn = true;
        i.snap.actions.push(ActionReceipt::from_files(
            "a2",
            "bash",
            "running",
            r#"{"title":"cargo test"}"#,
        ));
        assert_eq!(i.agent_phase(false), Some(AgentPhase::Working));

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
            frame: None,
            source: None,
            submission_id: None,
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
    }

    fn root_with_waiting_children(boot: &str) -> crate::state::Instance {
        use crate::client::Peer;
        use crate::model::{Activity, PendingRequest, ProcessNode};
        let mut inst = crate::agent_bridge::tests::mock_live_instance(boot, "/agent/8", "/agent/8");
        inst.snap.root_known = true;
        inst.snap.observed = Some(std::time::Instant::now());
        inst.snap.peers_observed = inst.snap.observed;
        inst.snap.activity = Activity::Idle;
        inst.snap.processes = vec![
            ProcessNode {
                pid: 8,
                parent_pid: None,
                agent_path: "/agent/8".into(),
                status: "running".into(),
                title: "Root".into(),
            },
            ProcessNode {
                pid: 12,
                parent_pid: Some(8),
                agent_path: "/agent/12".into(),
                status: "running".into(),
                title: "ws-checkout".into(),
            },
            ProcessNode {
                pid: 13,
                parent_pid: Some(8),
                agent_path: "/agent/13".into(),
                status: "running".into(),
                title: "ws-shipping".into(),
            },
        ];
        inst.snap.peers = vec![
            Peer {
                pending_origin: None,
                observed_node: None,
                continuity: None,
                external_progress: None,
                path: "/agent/12".into(),
                activity: Activity::Paused,
                requests: vec![PendingRequest::from_files(
                    "r1",
                    "question",
                    "Checkout tone",
                    r#"{"title":"Checkout tone","question":{"id":"tone","prompt":"Which tone?","options":[{"value":"concise","label":"Concise"}]}}"#,
                )],
                requests_complete: true,
                messages: Vec::new(),
                queue: Default::default(),
                delegation: None,
            },
            Peer {
                pending_origin: None,
                observed_node: None,
                continuity: None,
                external_progress: None,
                path: "/agent/13".into(),
                activity: Activity::Paused,
                requests: vec![PendingRequest::from_files(
                    "r2",
                    "confirmation",
                    "Shipping threshold",
                    "{}",
                )],
                requests_complete: true,
                messages: Vec::new(),
                queue: Default::default(),
                delegation: None,
            },
        ];
        for peer in &mut inst.snap.peers {
            peer.requests[0].review = Some(format!("review-{}", peer.path));
        }
        inst
    }

    #[test]
    fn root_inline_attention_aggregates_same_boot_children_without_duplicating_background_bar() {
        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            (nsh_core::prelude::view(), crate::state::Store::new())
        });
        harness.with_agent(move |_| {
            let mut root_inst = root_with_waiting_children("boot-1");
            // The Host roster includes the focused Agent. Its stale request
            // must not resurrect a decision absent from the focused snapshot.
            let mut stale = root_inst.snap.peers[0].clone();
            stale.path = root_inst.snap.agent.clone();
            root_inst.snap.peers.push(stale);
            let mut other_boot =
                crate::agent_bridge::tests::mock_live_instance("boot-2", "/agent/20", "/agent/20");
            other_boot.snap.requests = vec![PendingRequest::from_files(
                "r9",
                "confirmation",
                "Approve deploy",
                "{}",
            )];

            store.instances.set(vec![root_inst, other_boot]);
            assert_eq!(store.attention().len(), 3);
            store.focus.set(Some("boot-1".into()));

            let inline = store.inline_attention();
            assert_eq!(inline.len(), 2);
            assert_eq!(inline[0].agent, "/agent/12");
            assert_eq!(inline[1].agent, "/agent/13");

            // Same-boot child requests shown inline never duplicate in background_attention.
            let bg = store.background_attention();
            assert_eq!(bg.len(), 1);
            assert_eq!(bg[0].key, "boot-2");

            assert_eq!(
                store.current_inline_attention().map(|(i, n, _)| (i, n)),
                Some((0, 2))
            );
            store.step_inline_attention(1);
            assert_eq!(
                store
                    .current_inline_attention()
                    .map(|(i, n, a)| (i, n, a.agent)),
                Some((1, 2, "/agent/13".into()))
            );
        });
    }

    #[test]
    fn root_checks_live_ownership_and_deduplicates_only_within_an_agent() {
        use crate::state::ScopedWorkstream;

        let (mut h, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (nsh_core::prelude::view(), Store::new()));
        h.with_agent(move |_| {
            store.focus.set(Some("boot".into()));
            let mut i = root_with_waiting_children("boot");
            let request = i.snap.peers[0].requests[0].clone();
            i.snap.peers[0].requests.push(request.clone());
            i.snap.peers[1].requests = vec![request];
            i.snap.processes[1].parent_pid = None;
            i.snap.processes[2].parent_pid = Some(12);
            store.instances.set(vec![i.clone()]);
            assert!(store.inline_attention().is_empty(), "unrelated sessions");
            store.scoped_workstreams.with(|list| {
                list.push(ScopedWorkstream {
                    project_grant_ref: None,
                    agent: "/agent/12".into(),
                    boot: "boot".into(),
                    dir: "/one/docs".into(),
                    project_key: Some("one".into()),
                    posture: "governed".into(),
                })
            });
            store.projects.set(
                ["one", "two"]
                    .map(|key| {
                        serde_json::from_value(serde_json::json!({
                            "project_key": key, "canonical_root_path": format!("/{key}/docs")
                        }))
                        .unwrap()
                    })
                    .to_vec(),
            );
            let list = store.inline_attention();
            assert_eq!(list.len(), 2);
            assert_ne!(list[0].agent, list[1].agent);
            for a in &list {
                assert_eq!(
                    store.root_peer_label(&i, &a.agent).as_deref(),
                    Some("/one/docs")
                );
            }
            let mut intents = store.record_intents();
            store.select_yield(&list[1]);
            store
                .projects
                .update(|p| p[0].grant_ref = Some("replacement".into()));
            assert!(!store.respond(&list[1], "yes"));
            assert!(intents.try_recv().is_err());
            assert!(store.inline_attention().is_empty());
            store.projects.update(|p| {
                p[0].grant_ref = None;
                p[0].project_key = "rebound".into();
            });
            assert!(!store.respond(&list[1], "yes"));
            assert!(intents.try_recv().is_err());
            assert!(store.inline_attention().is_empty());
            assert_eq!(store.attention().len(), 3, "Monitor remains available");
            assert!(store.unverified_project_pending());
        });
    }

    #[test]
    fn root_reply_requires_the_same_live_agent_and_settled_input() {
        let (mut h, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (nsh_core::prelude::view(), Store::new()));
        h.with_agent(move |_| {
            store.focus.set(Some("boot".into()));
            let mut i = root_with_waiting_children("boot");
            let p = &mut i.snap.peers[0];
            p.requests.clear();
            p.activity = Activity::Idle;
            p.queue.known = true;
            p.queue.revision = 2;
            let message = |finality: &str| crate::model::parse_tape(
                format!(r#"{{"kind":"message","role":"assistant","submission_id":"turn","content":"ok"{finality}}}"#).as_bytes(), 1);
            p.messages = message(r#","final_response":true"#);
            store.instances.set(vec![i.clone()]);
            store.answered.set(vec![("boot".into(), "/agent/12".into(), "turn".into())]);
            use alan_agent_protocol::UiInputStatus::{Cancelled, Completed, Failed};
            assert!(store.root_replies().is_empty());
            for status in [Failed, Cancelled, Completed] {
                store.apply_batch(vec![crate::worker::Update::InputEnded {
                    key: "boot".into(), agent: "/agent/12".into(), id: "turn".into(), status, missed_steer: None,
                }]);
                assert_eq!(!store.root_replies().is_empty(), status == Completed);
            }
            // Even a successful tool-driven end may leave only intermediate text.
            i.snap.peers[0].messages = message("");
            store.instances.set(vec![i.clone()]);
            assert!(store.root_replies().is_empty());
            i.snap.peers[0].messages = message(r#","final_response":true"#);
            store.instances.set(vec![i.clone()]);
            for (boot, path, input, count) in [
                ("prior", "/agent/12", "turn", 0),
                ("boot", "/agent/13", "turn", 0),
                ("boot", "/agent/12", "other", 0),
                ("boot", "/agent/12", "turn", 1),
            ] {
                store
                    .answered
                    .set(vec![(boot.into(), path.into(), input.into())]);
                assert_eq!(store.root_replies().len(), count);
            }
            i.snap.peers[0]
                .queue
                .uncertain_submission_ids
                .push("turn".into());
            store.instances.set(vec![i.clone()]);
            assert!(store.root_replies().is_empty());
            i.snap.peers[0].queue.uncertain_submission_ids.clear();
            i.snap.peers_observed = None;
            store.instances.set(vec![i]);
            assert!(store.root_replies().is_empty());
        });
    }

    #[test]
    fn fallback_root_stale_or_unreviewable_peers_cannot_raise_decisions() {
        let (mut h, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (nsh_core::prelude::view(), Store::new()));
        h.with_agent(move |_| {
            store.focus.set(Some("boot".into()));
            let check = |mutate: fn(&mut Instance)| {
                let mut i = root_with_waiting_children("boot");
                mutate(&mut i);
                store.instances.set(vec![i]);
                assert!(store.inline_attention().is_empty());
            };
            check(|i| i.snap.root_known = false);
            check(|i| i.snap.observed = None);
            check(|i| i.snap.peers_observed = None);
            check(|i| {
                i.snap.processes[1].parent_pid = Some(13);
                i.snap.processes[2].parent_pid = Some(12);
            });
            check(|i| {
                i.snap.peers[0].requests[0].review = None;
                i.snap.peers[1].requests[0].review = Some("".into());
            });
        });
    }

    #[test]
    fn replacing_the_same_request_path_retires_the_answer_and_requires_new_review() {
        let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (nsh_core::prelude::view(), store)
        });
        h.with_agent(move |_| {
            store.focus.set(Some("boot".into()));
            store
                .instances
                .set(vec![root_with_waiting_children("boot")]);
            let selected = store.inline_attention().remove(0);
            store.select_yield(&selected);
            store.answer_draft.set("private answer".into());
            let mut intents = store.record_intents();
            store
                .instances
                .update(|v| v[0].snap.peers[0].requests[0].review = Some("replacement".into()));
            assert!(!store.respond(&selected, "approve"));
            assert!(intents.try_recv().is_err());
        });
        h.flush_tasks();
        h.with_agent(move |_| {
            assert!(store.yield_selection.get().is_none());
            assert!(store.answer_draft.get().is_empty());
            assert_eq!(store.inline_attention().len(), 2);
        });
    }

    #[test]
    fn reviewing_a_vm_child_preserves_local_scope_focus_and_unsent_text() {
        use crate::desktop::{
            Target,
            scope::{HostScope, MachineScope},
        };
        use crate::worker::Intent;
        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = crate::state::Store::new();
            crate::desktop::install(store);
            let _ = crate::agent_bridge::install_agent_bridge(store);
            (crate::desktop::render(store), store)
        });
        harness.with_agent(move |_| {
            let mut rx = store.record_intents();
            store.instances.set(vec![
                root_with_waiting_children("mac"),
                root_with_waiting_children("vm"),
            ]);
            store.workstation.update(|w| {
                w.status = Some(crate::workstation::WorkstationStatusReport {
                    boot_id: Some("vm".into()),
                    ..Default::default()
                })
            });
            store.open_tile(Target::Agent("mac".into(), "/agent/8".into()), false);
            let scope = MachineScope::Host(HostScope::LocalNative);
            store.desktop.scope.set(scope.clone());
            store.draft.set("unfinished".into());
            let tile = store.desktop.active_id();
            store.step_inline_attention(1);
            let bg = store.background_attention();
            let request = bg.first().expect("VM question");
            assert_eq!(request.key, "vm");
            store.review_yield(request);
            assert!(store.yield_inspect_open.get());
            assert!(store.respond(request, "concise"));
            assert_eq!(store.desktop.active_id(), tile);
            assert_eq!(store.desktop.scope.get_untracked(), scope);
            assert_eq!(store.draft.get_untracked(), "unfinished");
            let replies = std::iter::from_fn(|| rx.try_recv().ok())
                .filter_map(|event| match event {
                    Intent::Respond {
                        key,
                        agent,
                        request_id,
                        ..
                    } => Some((key, agent, request_id)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                replies,
                vec![(
                    "vm".to_string(),
                    request.agent.clone(),
                    request.request.id.clone()
                )]
            );
            store.instances.update(|v| v.retain(|i| i.key() == "mac"));
            store.respond(request, "concise");
            assert!(rx.try_recv().is_err());
        });
    }

    #[test]
    fn answering_same_boot_child_from_root_preserves_root_focus() {
        use crate::worker::Intent;

        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            (nsh_core::prelude::view(), crate::state::Store::new())
        });
        harness.with_agent(move |_| {
            let mut rx = store.record_intents();
            store
                .instances
                .set(vec![root_with_waiting_children("boot-1")]);
            store.focus.set(Some("boot-1".into()));

            let child_att = store
                .inline_attention()
                .into_iter()
                .find(|a| a.agent == "/agent/12")
                .expect("child attention present");
            store.respond(&child_att, "concise");

            match rx.try_recv().expect("respond intent queued") {
                Intent::Respond {
                    key,
                    agent,
                    request_id,
                    ..
                } => {
                    assert_eq!(key, "boot-1");
                    assert_eq!(agent, "/agent/12");
                    assert_eq!(request_id, "r1");
                }
                other => panic!("expected Intent::Respond, got {other:?}"),
            }
            assert_eq!(
                store.with_focused(|i| (i.key().to_string(), i.agent_path())),
                Some(("boot-1".into(), "/agent/8".into()))
            );
        });
    }
}
