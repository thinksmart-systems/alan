//! General-purpose real-time Agents Monitor panel.
//!
//! Projects every live Agent Process (local root/child and externally delegated
//! agents) directly from `store.instances` with zero extra runtime state and
//! zero second queue.

use crate::{
    model::{ActionReceipt, Activity, Message, PendingRequest, Role},
    state::{Instance, Link, Store, preview},
    worker::{Control, Intent},
};
use alan_agent_protocol::UiQueueSnapshot;

mod evidence;
pub(super) mod ordering;

pub(super) const ORDER_SOURCE: &str = include_str!("agents_monitor/ordering.rs");
pub(super) const ORDER_PATH: &str = "apps/alan-gui/src/desktop/agents_monitor/ordering.rs";
pub(super) static ORDER_REVISION: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| format!("sha256:{}", digest(ORDER_SOURCE)));

pub(super) fn digest(text: &str) -> String {
    use sha2::{Digest, Sha256};
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in Sha256::digest(text) {
        out.push(HEX[usize::from(byte >> 4)] as char);
        out.push(HEX[usize::from(byte & 15)] as char);
    }
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MonitorFilter {
    #[default]
    All,
    NeedsYou,
    External,
    Running,
}

impl MonitorFilter {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::NeedsYou => "Needs You",
            Self::External => "External",
            Self::Running => "Running",
        }
    }

    pub(crate) fn matches(self, entry: &AgentEntry) -> bool {
        match self {
            Self::All => true,
            Self::NeedsYou => matches!(
                entry.state,
                AgentState::NeedsYou | AgentState::WaitingPermission
            ),
            Self::External => entry.source == AgentSource::External,
            // An external client may retain control between turns.
            Self::Running => entry.state == AgentState::Running,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentSource {
    External,
    Terminal,
    Managed,
}

impl AgentSource {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::External => "External",
            Self::Terminal => "Terminal",
            Self::Managed => "Managed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentState {
    NeedsYou,
    WaitingPermission,
    Running,
    ExternalActive,
    Held,
    Paused,
    Idle,
    Unknown,
}

impl AgentState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs You",
            Self::WaitingPermission => "Waiting for permission",
            Self::Running => "Running",
            Self::ExternalActive => "External control",
            Self::Held => "Held",
            Self::Paused => "Paused",
            Self::Idle => "Idle",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentEntry {
    pub(super) effects: Option<alan_agent_protocol::continuity::Effects>,
    pub(super) personal: bool,
    pub instance_key: String,
    pub instance_label: String,
    pub short_id: String,
    pub agent_path: String,
    pub path_badge: String,
    pub parent: Option<(String, String)>,
    pub stream: Option<(&'static str, String, String)>,
    pub title: String,
    pub source: AgentSource,
    pub state: AgentState,
    pub(super) evidence: evidence::Evidence,
    pub delegation: Option<(&'static str, u64)>,
    pub pending_requests: usize,
    pub first_request_id: Option<String>,
    pub paused_queue_count: usize,
    pub queue_paused: bool,
    pub preview: String,
}

fn unnamed(title: &str) -> bool {
    matches!(
        title.trim(),
        "" | "Root" | "root" | "Agent" | "Process" | "Subagent"
    )
}

impl AgentEntry {
    /// Use the workspace for an unnamed root. Unnamed children still need distinct labels.
    pub(crate) fn display_title(&self) -> &str {
        match self.title.trim() {
            title if unnamed(title) => {
                if self.path_badge == "root" {
                    &self.instance_label
                } else {
                    &self.path_badge
                }
            }
            title => title,
        }
    }

    pub(crate) fn relationship(&self) -> String {
        if self.path_badge == "root" {
            return "Root".into();
        }
        let mut parts = Vec::new();
        if let Some((_, parent)) = &self.parent {
            parts.push(format!("↳ {parent}"));
        }
        if let Some((kind, ..)) = &self.stream {
            parts.push((*kind).to_string());
        }
        parts.join(" · ")
    }

    pub(crate) fn row_key(&self) -> String {
        let content_sig = crate::model::content_hash(&(
            &self.preview,
            &self.parent,
            &self.path_badge,
            &self.stream,
            &self.first_request_id,
            &self.title,
            &self.instance_label,
            self.personal,
            self.source.label(),
            self.queue_paused,
        ));
        format!(
            "{}:{}:{:?}:{}:{}:{:?}:{:016x}",
            self.instance_key,
            self.agent_path,
            self.state,
            self.pending_requests,
            self.paused_queue_count,
            self.delegation,
            content_sig,
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MonitorSummary {
    pub total: usize,
    pub needs_you: usize,
    pub external: usize,
    pub running: usize,
    pub held_or_paused: usize,
}

impl MonitorSummary {
    pub(crate) fn count_for(self, filter: MonitorFilter) -> usize {
        match filter {
            MonitorFilter::All => self.total,
            MonitorFilter::NeedsYou => self.needs_you,
            MonitorFilter::External => self.external,
            MonitorFilter::Running => self.running,
        }
    }

    pub(crate) fn from_entries(entries: &[AgentEntry]) -> Self {
        let mut s = Self {
            total: entries.len(),
            ..Default::default()
        };
        for entry in entries {
            if MonitorFilter::NeedsYou.matches(entry) {
                s.needs_you += 1;
            }
            if MonitorFilter::External.matches(entry) {
                s.external += 1;
            }
            if MonitorFilter::Running.matches(entry) {
                s.running += 1;
            }
            if matches!(entry.state, AgentState::Held | AgentState::Paused) {
                s.held_or_paused += 1;
            }
        }
        s
    }

    pub(crate) fn tooltip_text(self) -> String {
        if self.total == 0 {
            return "Agents Monitor · No live Agents".into();
        }
        let mut parts = vec![format!("{} live", self.total)];
        if self.needs_you > 0 {
            parts.push(format!("{} needs you", self.needs_you));
        }
        if self.running > 0 {
            parts.push(format!("{} running", self.running));
        }
        if self.external > 0 {
            parts.push(format!("{} external", self.external));
        }
        if self.held_or_paused > 0 {
            parts.push(format!("{} held/paused", self.held_or_paused));
        }
        format!("Agents Monitor · {}", parts.join(" · "))
    }
}

pub(crate) fn summarize(instances: &[Instance]) -> MonitorSummary {
    let entries = project_agents(instances);
    MonitorSummary::from_entries(&entries)
}

/// Pure projection of all live Agent Processes across attached instances.
pub(crate) fn project_agents(instances: &[Instance]) -> Vec<AgentEntry> {
    let mut entries = Vec::new();
    for inst in instances.iter().filter(|i| i.link == Link::Live) {
        let mut seen_focused = false;
        for proc in &inst.snap.processes {
            if inst.snap_current() && inst.snap.agent == proc.agent_path {
                seen_focused = true;
            }
            if proc.status != "exited" {
                entries.push(build_entry(inst, &proc.agent_path, &proc.title));
            }
        }
        if !seen_focused
            && inst.snap_current()
            && !inst.snap.agent.is_empty()
            && inst.snap.child_issue != Some(crate::client::ChildIssue::Exited)
        {
            let title = if inst.snap.agent == inst.snap.root_agent {
                "Root"
            } else {
                ""
            };
            entries.push(build_entry(inst, &inst.snap.agent, title));
        }
    }
    entries.sort_by(|a, b| a.order_against(b).0);
    entries
}

pub(crate) fn filter_agents(entries: &[AgentEntry], filter: MonitorFilter) -> Vec<AgentEntry> {
    entries
        .iter()
        .filter(|entry| filter.matches(entry))
        .cloned()
        .collect()
}

// A service process is not a parent Agent. Follow only Agent edges from
// this boot and reject cyclic chains, even if the first edge looks valid.
fn parent_agent(inst: &Instance, path: &str) -> Option<(String, String)> {
    let snap = &inst.snap;
    let child = snap.processes.iter().find(|n| n.agent_path == path)?;
    if child.status != "running" {
        return None;
    }
    let mut seen = std::collections::HashSet::from([child.pid]);
    let mut next = child.parent_pid;
    let mut parent = None;
    while let Some(pid) = next {
        if !seen.insert(pid) {
            return None;
        }
        let Some(node) = snap
            .processes
            .iter()
            .find(|p| p.pid == pid && p.status == "running")
        else {
            break;
        };
        let root = snap.root_known && node.agent_path == snap.root_agent;
        parent.get_or_insert_with(|| {
            let label = if root {
                "Root".to_string()
            } else if unnamed(&node.title) {
                format!("#{pid}")
            } else {
                preview(&node.title, 24)
            };
            (node.agent_path.clone(), label)
        });
        if root {
            break;
        }
        next = node.parent_pid;
    }
    parent
}

/// The turn status describes this Agent's own work, not its siblings.
pub(crate) fn running_children(inst: &Instance) -> usize {
    if !inst.snap_current() || !crate::activity::fresh(inst.snap.peers_observed) {
        return 0;
    }
    inst.snap
        .peers
        .iter()
        .filter(|p| {
            p.activity == Activity::Running
                && parent_agent(inst, &p.path).is_some_and(|(parent, _)| parent == inst.snap.agent)
        })
        .count()
}

fn build_entry(inst: &Instance, agent_path: &str, proc_title: &str) -> AgentEntry {
    let is_focused_snap = inst.snap_current() && inst.snap.agent == agent_path;
    let peer = if is_focused_snap {
        None
    } else {
        inst.snap.peers.iter().find(|p| p.path == agent_path)
    };
    let is_root = inst.snap.root_known && agent_path == inst.snap.root_agent;
    let parent = (!is_root).then(|| parent_agent(inst, agent_path)).flatten();
    // A Workstream can be running in a child. Retained history and resumable
    // checkpoints are not additional live Agents.
    let mut owners = inst.snap.work.iter().filter(|choice| {
        matches!(&choice.destination, crate::work::Destination::Focus { path, run }
            if path == agent_path && !run.is_empty())
            && choice.current(inst)
    });
    let owner = owners.next().filter(|_| owners.next().is_none());
    let stream = owner.map(|choice| {
        let kind = match choice.persistent {
            Some(true) => "Workstream",
            Some(false) => "One-off",
            None => "Work",
        };
        (kind, choice.root.project_key.clone(), choice.name.clone())
    });
    let proc_title = owner
        .filter(|c| c.title != c.name)
        .map_or(proc_title, |c| c.title.as_str());
    let path_badge = if is_root {
        "root".to_string()
    } else {
        let pid = agent_path.rsplit('/').next().unwrap_or(agent_path);
        format!("#{pid}")
    };

    let delegation = if is_focused_snap {
        inst.snap.delegation
    } else {
        peer.and_then(|p| p.delegation)
    };

    let source = if delegation.is_some() {
        AgentSource::External
    } else if inst.is_tty() {
        AgentSource::Terminal
    } else {
        AgentSource::Managed
    };

    let (activity, queue, requests, requests_complete, fresh, messages, actions) =
        if is_focused_snap {
            (
                inst.snap.activity,
                Some(&inst.snap.queue),
                inst.snap.requests.as_slice(),
                inst.snap.requests_complete,
                crate::activity::fresh(inst.snap.observed) && inst.snap.child_issue.is_none(),
                inst.snap.messages.as_slice(),
                inst.snap.actions.as_slice(),
            )
        } else if let Some(p) = peer {
            (
                p.activity,
                Some(&p.queue),
                p.requests.as_slice(),
                p.requests_complete,
                crate::activity::fresh(inst.snap.peers_observed),
                p.messages.as_slice(),
                &[][..],
            )
        } else {
            (
                Activity::Unknown,
                None,
                &[][..],
                false,
                false,
                &[][..],
                &[][..],
            )
        };

    let (state, reason) = evidence::classify_state(
        activity,
        queue,
        requests.len(),
        requests_complete,
        delegation,
        fresh,
    );
    let queue_paused = queue.is_some_and(|q| q.paused);
    let paused_queue_count = queue
        .filter(|q| q.paused)
        .map_or(0, |q| q.pending_submission_ids.len());
    let progress = if is_focused_snap {
        inst.snap.external_progress.as_deref()
    } else {
        peer.and_then(|p| p.external_progress.as_deref())
    };
    let latest_preview = match progress {
        Some(text)
            if fresh
                && requests_complete
                && requests.is_empty()
                && matches!(delegation, Some(("takeover", _))) =>
        {
            format!("External · {}", preview(text, 76))
        }
        _ => build_preview(requests, delegation, actions, messages, proc_title),
    };

    AgentEntry {
        personal: false,
        effects: None,
        instance_key: inst.key().to_string(),
        instance_label: inst.label(),
        short_id: inst.candidate.short_id(),
        agent_path: agent_path.to_string(),
        path_badge,
        parent,
        stream,
        // Match the conversation tile when a process has no user-facing name.
        title: if unnamed(proc_title)
            && let Some(input) = messages
                .iter()
                .find(|m| matches!(m.role, Role::User | Role::Command))
        {
            preview(&input.text, 52)
        } else {
            proc_title.to_string()
        },
        source,
        state,
        evidence: evidence::Evidence {
            observation: if is_focused_snap {
                if inst.snap.child_issue.is_some() {
                    "Focused · child unavailable"
                } else if inst.snap.observed.is_none() {
                    "Focused · unobserved"
                } else if fresh {
                    "Focused · fresh"
                } else {
                    "Focused · stale"
                }
            } else if peer.is_none() || inst.snap.peers_observed.is_none() {
                "Peer · unobserved"
            } else if fresh {
                "Peer · fresh"
            } else {
                "Peer · stale"
            },
            activity,
            complete: requests_complete,
            reason,
            queue: queue.filter(|q| q.known).map(Into::into),
        },
        delegation,
        pending_requests: requests.len(),
        first_request_id: requests.first().map(|r| r.id.clone()),
        paused_queue_count,
        queue_paused,
        preview: latest_preview,
    }
}

fn build_preview(
    requests: &[PendingRequest],
    delegation: Option<(&'static str, u64)>,
    actions: &[ActionReceipt],
    messages: &[Message],
    proc_title: &str,
) -> String {
    if let Some(req) = requests.first() {
        return format!("Needs you: {}", preview(&req.title, 76));
    }
    if matches!(delegation, Some(("grant", _))) {
        return "External agent requests control".into();
    }
    if let Some(action) = actions.iter().rev().find(|a| a.in_current_turn) {
        let label = if action.title.trim().is_empty() {
            action.name.as_str()
        } else {
            action.title.as_str()
        };
        if !label.trim().is_empty() {
            return preview(label, 84);
        }
    }
    if let Some(msg) = messages.iter().rev().find(|m| !m.text.trim().is_empty()) {
        return preview(&msg.text, 84);
    }
    if !unnamed(proc_title) {
        return preview(proc_title, 84);
    }
    "No recent activity".into()
}

pub(crate) fn apply_delegation(store: Store, key: &str, agent: &str, verb: &'static str, rev: u64) {
    let still_valid = store.instances.with_untracked(|list| {
        list.iter().any(|i| {
            i.key() == key
                && i.link == Link::Live
                && i.snap_current()
                && ((i.snap.agent == agent && i.snap.delegation == Some((verb, rev)))
                    || i.snap
                        .peers
                        .iter()
                        .any(|p| p.path == agent && p.delegation == Some((verb, rev))))
        })
    });
    if still_valid {
        let operation = Control::Delegation(verb, rev);
        store.send(Intent::Control {
            key: key.into(),
            agent: agent.into(),
            operation,
        });
    } else {
        store
            .toast
            .set(Some(("Agent changed. Check control again.".into(), false)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent_bridge::tests::mock_live_instance,
        client::Peer,
        desktop::delegation::parse_control,
        model::{PendingRequest, ProcessNode},
    };

    fn make_instance(boot: &str, label: &str, managed: bool) -> Instance {
        let mut i = mock_live_instance(boot, "/agent/1", "/agent/1");
        i.managed = managed;
        i.snap.root_known = true;
        i.project_name = Some(label.into());
        i.snap.observed = Some(std::time::Instant::now());
        i.snap.peers_observed = Some(std::time::Instant::now());
        i.snap.requests_complete = true;
        i.snap.processes = vec![ProcessNode {
            pid: 1,
            agent_path: "/agent/1".into(),
            parent_pid: None,
            title: "Root".into(),
            status: "running".into(),
        }];
        i
    }

    #[test]
    fn first_difference_explains_the_actual_precedence() {
        let mut a = project_agents(&[make_instance("boot", "Beta", true)]).remove(0);
        let mut b = a.clone();
        a.state = AgentState::NeedsYou;
        b.state = AgentState::Idle;
        b.pending_requests = 2;
        b.instance_label = "Alpha".into();
        b.agent_path = "/agent/10".into();
        a.agent_path = "/agent/2".into();
        let check = |a: &AgentEntry, b: &AgentEntry, why| {
            assert_eq!(a.order_against(b), (std::cmp::Ordering::Less, why));
            assert!(b.order_against(a).0.is_gt());
        };
        check(&a, &b, "Lower state rank first");
        b.state = a.state;
        check(&b, &a, "More pending requests first");
        a.pending_requests = 2;
        check(&b, &a, "Instance label in text order");
        a.instance_label = b.instance_label.clone();
        check(&b, &a, "Agent path in text order");
    }

    #[test]
    fn a_delegated_stream_is_one_live_agent_with_two_independent_relationships() {
        use crate::work::{Choice, Destination, ProjectRoot};
        let mut i = make_instance("host", "docs", true);
        for (pid, parent, title) in [(2, 1, "Check"), (3, 2, "Index"), (4, 9, "Independent")] {
            i.snap.processes.push(ProcessNode {
                pid,
                parent_pid: Some(parent),
                agent_path: format!("/agent/{pid}"),
                title: title.into(),
                status: "running".into(),
            });
        }
        let root = ProjectRoot {
            boot_id: i.key().into(),
            root_pid: 1,
            project_key: "docs".into(),
            root_rollout_id: None,
        };
        i.snap.project_root = Some(root.clone());
        i.snap.work.push(Choice {
            root,
            title: "Readme".into(),
            name: "check-docs".into(),
            persistent: Some(true),
            destination: Destination::Focus {
                path: "/agent/2".into(),
                run: "run".into(),
            },
        });
        let lookup = |i: &Instance, pid| {
            project_agents(std::slice::from_ref(i))
                .into_iter()
                .find(|e| e.agent_path == format!("/agent/{pid}"))
                .expect("live row")
        };
        assert_eq!(summarize(std::slice::from_ref(&i)).total, 4);
        i.snap.peers = (2..=4)
            .map(|pid| Peer {
                path: format!("/agent/{pid}"),
                activity: Activity::Running,
                ..Default::default()
            })
            .collect();
        assert_eq!(running_children(&i), 1);
        let mut leaf = i.clone();
        leaf.agent = Some("/agent/3".into());
        leaf.snap.agent = "/agent/3".into();
        assert_eq!(running_children(&leaf), 0);
        assert_eq!(lookup(&i, 1).relationship(), "Root");
        let child = lookup(&i, 2);
        assert_eq!(child.relationship(), "↳ Root · Workstream");
        assert_eq!(child.display_title(), "Readme");
        assert_eq!(lookup(&i, 3).relationship(), "↳ Check");
        assert_eq!(lookup(&i, 4).relationship(), "");
        i.snap.work[0].persistent = Some(false);
        assert_eq!(lookup(&i, 2).relationship(), "↳ Root · One-off");
        i.snap.work[0].root.boot_id = "other".into();
        assert_eq!(lookup(&i, 2).relationship(), "↳ Root");
        i.snap.root_known = false;
        assert_eq!(lookup(&i, 1).relationship(), "");
        i.snap.processes[1].parent_pid = Some(3);
        assert_eq!(lookup(&i, 3).relationship(), "");
    }

    #[test]
    fn empty_state_when_no_live_instances() {
        let entries = project_agents(&[]);
        assert!(entries.is_empty());
        let summary = MonitorSummary::from_entries(&entries);
        assert_eq!(summary.total, 0);
        assert_eq!(summary.needs_you, 0);
        assert_eq!(summary.external, 0);
        assert_eq!(summary.running, 0);
        assert_eq!(summary.tooltip_text(), "Agents Monitor · No live Agents");
    }

    #[test]
    fn priority_sorting_orders_needs_you_then_running_then_held_then_idle() {
        let mut idle = make_instance("b-idle", "alpha", true);
        idle.snap.activity = Activity::Idle;

        let mut held = make_instance("b-held", "beta", false);
        held.snap.activity = Activity::Idle;
        held.snap.delegation = parse_control(b"held 12");

        let mut running = make_instance("b-run", "gamma", true);
        running.snap.activity = Activity::Running;

        let mut waiting_perm = make_instance("b-wait", "delta", false);
        waiting_perm.snap.activity = Activity::Idle;
        waiting_perm.snap.delegation = parse_control(b"waiting 7");

        let mut needs_you = make_instance("b-needs", "epsilon", true);
        needs_you.snap.activity = Activity::Paused;
        needs_you.snap.requests.push(PendingRequest::from_files(
            "r1",
            "confirmation",
            "Approve patch?",
            "",
        ));

        let mut ext_active = make_instance("b-ext", "zeta", false);
        ext_active.snap.activity = Activity::Idle;
        ext_active.snap.delegation = parse_control(b"active 9");

        let entries = project_agents(&[idle, held, running, waiting_perm, needs_you, ext_active]);
        assert!(entries[0].state_evidence().contains("First request · r1"));
        assert!(!entries[0].state_evidence().contains("Approve patch?"));
        let states: Vec<AgentState> = entries.iter().map(|e| e.state).collect();
        assert_eq!(
            states,
            vec![
                AgentState::NeedsYou,
                AgentState::WaitingPermission,
                AgentState::Running,
                AgentState::ExternalActive,
                AgentState::Held,
                AgentState::Idle,
            ]
        );
    }

    #[test]
    fn filters_partition_all_needs_you_external_and_running() {
        let mut root_with_child = make_instance("b-1", "alan", true);
        root_with_child.snap.activity = Activity::Running;
        root_with_child.snap.processes.push(ProcessNode {
            pid: 9,
            agent_path: "/agent/9".into(),
            parent_pid: Some(1),
            title: "Reviewer".into(),
            status: "running".into(),
        });
        root_with_child.snap.peers.push(Peer {
            path: "/agent/9".into(),
            activity: Activity::Paused,
            requests_complete: true,
            requests: vec![PendingRequest::from_files("r2", "input", "Continue?", "")],
            ..Default::default()
        });

        let mut ext_waiting = make_instance("b-2", "codex", false);
        ext_waiting.snap.activity = Activity::Idle;
        ext_waiting.snap.delegation = parse_control(b"waiting 4");

        let mut ext_active = make_instance("b-3", "antigravity", false);
        ext_active.snap.activity = Activity::Idle;
        ext_active.snap.delegation = parse_control(b"active 5");

        let entries = project_agents(&[root_with_child, ext_waiting, ext_active]);
        assert_eq!(filter_agents(&entries, MonitorFilter::All).len(), 4);
        assert_eq!(filter_agents(&entries, MonitorFilter::NeedsYou).len(), 2);
        assert_eq!(filter_agents(&entries, MonitorFilter::External).len(), 2);
        assert_eq!(filter_agents(&entries, MonitorFilter::Running).len(), 1);

        let summary = MonitorSummary::from_entries(&entries);
        assert_eq!(summary.count_for(MonitorFilter::All), 4);
        assert_eq!(summary.count_for(MonitorFilter::NeedsYou), 2);
        assert_eq!(summary.count_for(MonitorFilter::External), 2);
        assert_eq!(summary.count_for(MonitorFilter::Running), 1);
    }

    #[test]
    fn external_control_survives_a_completed_turn_without_inflating_running() {
        let mut client = make_instance("external", "codex", false);
        client.snap.delegation = parse_control(b"active 5");
        client.snap.external_progress = Some("Tests passed".into());
        assert_eq!(
            project_agents(std::slice::from_ref(&client))[0].preview,
            "External · Tests passed"
        );
        for (activity, running, paused) in [
            (Activity::Running, 1, 0),
            (Activity::Paused, 0, 1),
            (Activity::Idle, 0, 0),
        ] {
            client.snap.activity = activity;
            let counts = summarize(std::slice::from_ref(&client));
            assert_eq!(counts.external, 1);
            assert_eq!(counts.running, running);
            assert_eq!(counts.held_or_paused, paused);
        }
    }

    #[test]
    fn delegation_badge_and_source_mapping_and_path_badges() {
        let mut managed_inst = make_instance("b-m", "proj-m", true);
        managed_inst.snap.processes.push(ProcessNode {
            pid: 42,
            agent_path: "/agent/42".into(),
            parent_pid: Some(1),
            title: "Child".into(),
            status: "running".into(),
        });

        let mut tty_inst = make_instance("b-t", "proj-t", false);
        tty_inst.snap.activity = Activity::Idle;

        let mut ext_inst = make_instance("b-e", "proj-e", false);
        ext_inst.snap.delegation = parse_control(b"held 99");

        let entries = project_agents(&[managed_inst, tty_inst, ext_inst]);
        let find = |boot: &str, path: &str| {
            entries
                .iter()
                .find(|e| e.instance_key == boot && e.agent_path == path)
                .cloned()
                .expect("entry present")
        };

        let root = find("b-m", "/agent/1");
        assert_eq!(root.path_badge, "root");
        assert_eq!(root.source, AgentSource::Managed);

        let child = find("b-m", "/agent/42");
        assert_eq!(child.path_badge, "#42");
        assert_eq!(child.source, AgentSource::Managed);
        assert_eq!(child.state, AgentState::Unknown);

        let tty = find("b-t", "/agent/1");
        assert_eq!(tty.source, AgentSource::Terminal);
        assert_eq!(tty.state, AgentState::Idle);

        let ext = find("b-e", "/agent/1");
        assert_eq!(ext.source, AgentSource::External);
        assert_eq!(ext.state, AgentState::Held);
        assert_eq!(ext.delegation, Some(("handback", 99)));
    }

    #[test]
    fn row_key_invalidates_when_preview_or_request_changes() {
        let mut inst = make_instance("b-live", "alan", true);
        inst.snap.activity = Activity::Running;
        inst.snap.messages.push(Message {
            role: Role::User,
            text: "Investigate launch latency".into(),
            source: None,
            command_id: None,
            output: None,
        });
        inst.snap.messages.push(Message {
            role: crate::model::Role::Assistant,
            text: "Step 1: reading files".into(),
            source: None,
            command_id: None,
            output: None,
        });
        let first = project_agents(std::slice::from_ref(&inst));
        assert_eq!(first[0].display_title(), "Investigate launch latency");
        assert_eq!(first[0].preview, "Step 1: reading files");
        let key_1 = first[0].row_key();

        inst.snap.messages.push(Message {
            role: crate::model::Role::Assistant,
            text: "Step 2: running tests".into(),
            source: None,
            command_id: None,
            output: None,
        });
        let second = project_agents(std::slice::from_ref(&inst));
        let key_2 = second[0].row_key();
        assert_ne!(key_1, key_2, "preview change must invalidate row_key");

        inst.snap.requests.push(PendingRequest::from_files(
            "r10",
            "confirmation",
            "Approve?",
            "",
        ));
        let third = project_agents(std::slice::from_ref(&inst));
        let key_3 = third[0].row_key();
        inst.snap.requests[0].id = "r11".into();
        let fourth = project_agents(std::slice::from_ref(&inst));
        let key_4 = fourth[0].row_key();
        assert_ne!(key_3, key_4, "request id change must invalidate row_key");
    }

    #[test]
    fn unknown_state_when_evidence_is_missing_stale_or_incomplete() {
        let stale_ts = Some(std::time::Instant::now() - crate::worker::HEARTBEAT * 4);

        let mut stale = make_instance("b-stale", "stale", true);
        stale.snap.activity = Activity::Running;
        stale.snap.observed = stale_ts;

        let mut incomplete = make_instance("b-inc", "inc", true);
        incomplete.snap.activity = Activity::Idle;
        incomplete.snap.requests_complete = false;

        let mut stale_peer = make_instance("b-peer", "peer", true);
        stale_peer.snap.activity = Activity::Idle;
        stale_peer.snap.peers_observed = stale_ts;
        stale_peer.snap.processes.push(ProcessNode {
            pid: 9,
            agent_path: "/agent/9".into(),
            parent_pid: Some(1),
            title: "Child".into(),
            status: "running".into(),
        });
        stale_peer.snap.peers.push(Peer {
            path: "/agent/9".into(),
            activity: Activity::Running,
            requests_complete: true,
            ..Default::default()
        });

        let entries = project_agents(&[stale, incomplete, stale_peer]);
        let traces: Vec<_> = entries.iter().map(AgentEntry::state_evidence).collect();
        for expected in [
            "Focused · stale",
            "Peer · stale",
            "Incomplete request list",
            "Queue unavailable",
        ] {
            assert!(traces.iter().any(|t| t.contains(expected)), "{traces:?}");
        }
        let state_of = |boot: &str, path: &str| {
            entries
                .iter()
                .find(|e| e.instance_key == boot && e.agent_path == path)
                .expect("entry")
                .state
        };
        assert_eq!(state_of("b-stale", "/agent/1"), AgentState::Unknown);
        assert_eq!(state_of("b-inc", "/agent/1"), AgentState::Unknown);
        assert_eq!(state_of("b-peer", "/agent/9"), AgentState::Unknown);
        assert_eq!(state_of("b-peer", "/agent/1"), AgentState::Idle);
    }

    #[test]
    fn queue_evidence_distinguishes_held_from_paused_and_running() {
        let mut i = make_instance("b", "b", true);
        i.snap.activity = Activity::Idle;
        i.snap.queue = UiQueueSnapshot {
            known: true,
            revision: 12,
            active_submission_ids: vec!["private".into()],
            ..Default::default()
        };
        let row = |i: &Instance| project_agents(std::slice::from_ref(i)).remove(0);
        let running = row(&i);
        assert_eq!(running.state, AgentState::Running);
        assert!(
            running
                .state_evidence()
                .contains("Queue revision 12 · 1 active")
        );
        assert!(!running.state_evidence().contains("private"));
        i.snap.queue.paused = true;
        let paused = row(&i);
        assert_eq!(paused.state, AgentState::Paused);
        assert!(paused.state_evidence().contains("Queue paused"));
        i.snap.delegation = parse_control(b"held 6");
        let held = row(&i);
        assert_eq!(held.state, AgentState::Held);
        assert!(
            held.state_evidence()
                .contains("Control · handback · revision 6")
        );
    }

    #[test]
    fn exited_focused_process_is_not_readded_by_fallback() {
        let mut inst = make_instance("b-exit", "exited-proj", true);
        inst.snap.processes[0].status = "exited".into();
        let entries = project_agents(&[inst]);
        assert!(entries.is_empty());
    }
}
