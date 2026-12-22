//! General-purpose real-time Agents Monitor panel.
//!
//! Projects every live Agent Process (local root/child and externally delegated
//! agents) directly from `store.instances` with zero extra runtime state and
//! zero second queue.

use crate::{
    components::*,
    model::{ActionReceipt, Activity, Message, PendingRequest},
    state::{Instance, Link, Store, preview},
    worker::{Control, Intent},
};
use alan_agent_protocol::UiQueueSnapshot;
use nsh_core::prelude::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MonitorFilter {
    #[default]
    All,
    NeedsYou,
    External,
    Running,
}

impl MonitorFilter {
    const ALL: [Self; 4] = [Self::All, Self::NeedsYou, Self::External, Self::Running];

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
            Self::Running => matches!(
                entry.state,
                AgentState::Running | AgentState::ExternalActive
            ),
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

type ColorFn = fn() -> Hsla;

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

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs You",
            Self::WaitingPermission => "Waiting for permission",
            Self::Running => "Running",
            Self::ExternalActive => "External active",
            Self::Held => "Held",
            Self::Paused => "Paused",
            Self::Idle => "Idle",
            Self::Unknown => "Unknown",
        }
    }

    fn colors(self) -> (ColorFn, ColorFn) {
        match self {
            Self::NeedsYou | Self::WaitingPermission => (ink::wait, ink::warn_wash),
            Self::Running | Self::ExternalActive => (ink::run, ink::run_wash),
            Self::Held | Self::Paused => (ink::accent, ink::accent_wash),
            Self::Idle => (ink::muted, ink::well),
            Self::Unknown => (ink::faint, ink::well),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentEntry {
    pub instance_key: String,
    pub instance_label: String,
    pub short_id: String,
    pub agent_path: String,
    pub path_badge: String,
    pub title: String,
    pub source: AgentSource,
    pub state: AgentState,
    pub delegation: Option<(&'static str, u64)>,
    pub pending_requests: usize,
    pub first_request_id: Option<String>,
    pub paused_queue_count: usize,
    pub queue_paused: bool,
    pub preview: String,
}

impl AgentEntry {
    pub(crate) fn row_key(&self) -> String {
        let content_sig = crate::model::content_hash(&(
            &self.preview,
            &self.first_request_id,
            &self.title,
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
    entries.sort_by(|a, b| {
        a.state
            .priority_rank()
            .cmp(&b.state.priority_rank())
            .then_with(|| b.pending_requests.cmp(&a.pending_requests))
            .then_with(|| a.instance_label.cmp(&b.instance_label))
            .then_with(|| a.agent_path.cmp(&b.agent_path))
    });
    entries
}

pub(crate) fn filter_agents(entries: &[AgentEntry], filter: MonitorFilter) -> Vec<AgentEntry> {
    entries
        .iter()
        .filter(|entry| filter.matches(entry))
        .cloned()
        .collect()
}

fn build_entry(inst: &Instance, agent_path: &str, proc_title: &str) -> AgentEntry {
    let is_focused_snap = inst.snap_current() && inst.snap.agent == agent_path;
    let peer = if is_focused_snap {
        None
    } else {
        inst.snap.peers.iter().find(|p| p.path == agent_path)
    };
    let is_root = !inst.snap.root_agent.is_empty() && agent_path == inst.snap.root_agent;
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

    let state = classify_state(
        activity,
        queue,
        requests,
        requests_complete,
        delegation,
        fresh,
    );
    let queue_paused = queue.is_some_and(|q| q.paused || q.deferred);
    let paused_queue_count = queue
        .filter(|q| q.paused || q.deferred)
        .map_or(0, |q| q.pending_submission_ids.len());
    let latest_preview = build_preview(requests, delegation, actions, messages, proc_title);

    AgentEntry {
        instance_key: inst.key().to_string(),
        instance_label: inst.label(),
        short_id: inst.candidate.short_id(),
        agent_path: agent_path.to_string(),
        path_badge,
        title: proc_title.to_string(),
        source,
        state,
        delegation,
        pending_requests: requests.len(),
        first_request_id: requests.first().map(|r| r.id.clone()),
        paused_queue_count,
        queue_paused,
        preview: latest_preview,
    }
}

fn classify_state(
    activity: Activity,
    queue: Option<&UiQueueSnapshot>,
    requests: &[PendingRequest],
    requests_complete: bool,
    delegation: Option<(&'static str, u64)>,
    fresh: bool,
) -> AgentState {
    if !fresh {
        return AgentState::Unknown;
    }
    if !requests.is_empty() {
        return AgentState::NeedsYou;
    }
    if matches!(delegation, Some(("grant", _))) {
        return AgentState::WaitingPermission;
    }
    if activity == Activity::Running
        || queue.is_some_and(|q| !q.active_submission_ids.is_empty() && !q.paused)
    {
        return AgentState::Running;
    }
    if matches!(delegation, Some(("takeover", _))) {
        return AgentState::ExternalActive;
    }
    if matches!(delegation, Some(("handback", _))) {
        return AgentState::Held;
    }
    if activity == Activity::Paused
        || queue.is_some_and(|q| q.paused || q.deferred || !q.pending_submission_ids.is_empty())
    {
        return AgentState::Paused;
    }
    if activity == Activity::Idle && requests_complete {
        return AgentState::Idle;
    }
    AgentState::Unknown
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
    if let Some(action) = actions
        .iter()
        .rev()
        .find(|a| a.in_current_turn)
        .or_else(|| actions.last())
    {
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
    if !proc_title.trim().is_empty() && !proc_title.eq_ignore_ascii_case("root") {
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

fn review_entry(store: Store, key: &str, agent: &str, request_id: Option<&str>) {
    let found = store.attention().into_iter().find(|att| {
        att.key == key && att.agent == agent && request_id.is_none_or(|id| att.request.id == id)
    });
    store.desktop.agents_monitor.set(false);
    if let Some(att) = found {
        store.jump_to_yield(&att);
    } else {
        store.reveal_process(key, agent);
    }
}

fn pill(label: impl IntoReactive<SharedString>, fg: ColorFn, bg: ColorFn) -> View {
    view()
        .px(px(7.))
        .py(px(2.))
        .rounded(px(R_MD))
        .bg(bg)
        .flex_shrink_0()
        .child(styled(label, ts::CAPTION, 15., fg).font_weight(FontWeight::SEMIBOLD))
}

fn render_card(store: Store, entry: AgentEntry) -> View {
    let (state_fg, state_bg) = entry.state.colors();
    let (src_fg, src_bg): (ColorFn, ColorFn) = match entry.source {
        AgentSource::External => (ink::accent, ink::accent_wash),
        AgentSource::Terminal => (ink::muted, ink::well),
        AgentSource::Managed => (ink::text, ink::well),
    };

    let open_key = entry.instance_key.clone();
    let open_path = entry.agent_path.clone();
    let mut actions_row = row().gap(px(6.)).flex_shrink_0();
    if entry.pending_requests > 0 {
        let (rk, rp, rr) = (
            entry.instance_key.clone(),
            entry.agent_path.clone(),
            entry.first_request_id.clone(),
        );
        actions_row = actions_row.child(button_sized(
            "Review",
            Tone::Primary,
            BtnSize::Xs,
            move || review_entry(store, &rk, &rp, rr.as_deref()),
        ));
    }
    if let Some((verb, rev)) = entry.delegation
        && let Some((btn_label, tone)) = match verb {
            "grant" => Some(("Allow", Tone::Primary)),
            "takeover" => Some(("Take Over", Tone::Plain)),
            "handback" => Some(("Hand Back", Tone::Plain)),
            _ => None,
        }
    {
        let (dk, dp) = (entry.instance_key.clone(), entry.agent_path.clone());
        actions_row = actions_row.child(button_sized(btn_label, tone, BtnSize::Xs, move || {
            apply_delegation(store, &dk, &dp, verb, rev);
        }));
    }
    actions_row = actions_row.child(button_sized("Open", Tone::Plain, BtnSize::Xs, move || {
        store.desktop.agents_monitor.set(false);
        store.reveal_process(&open_key, &open_path);
    }));

    let mut meta_parts = Vec::new();
    if entry.pending_requests > 0 {
        meta_parts.push(if entry.pending_requests == 1 {
            "1 pending request".to_string()
        } else {
            format!("{} pending requests", entry.pending_requests)
        });
    }
    if entry.queue_paused || entry.paused_queue_count > 0 {
        if entry.paused_queue_count > 0 {
            meta_parts.push(format!("{} queued (paused)", entry.paused_queue_count));
        } else {
            meta_parts.push("queue paused".to_string());
        }
    }
    let meta_text = meta_parts.join(" · ");

    let mut header = row()
        .gap(px(6.))
        .min_w(px(0.))
        .child(
            body(entry.instance_label.clone())
                .font_weight(FontWeight::SEMIBOLD)
                .truncate(),
        )
        .child(mono_small(entry.path_badge.clone()).text_color(ink::accent))
        .child(pill(entry.source.label(), src_fg, src_bg))
        .child(pill(entry.state.label(), state_fg, state_bg));

    if !entry.title.is_empty() && !entry.title.eq_ignore_ascii_case("root") {
        header = header.child(caption(preview(&entry.title, 28)).truncate());
    }

    let mut body_col = column()
        .gap(px(4.))
        .flex_1()
        .min_w(px(0.))
        .child(header)
        .child(small(entry.preview).truncate());

    if !meta_text.is_empty() {
        body_col = body_col.child(
            caption(meta_text)
                .font_weight(FontWeight::MEDIUM)
                .text_color(if entry.pending_requests > 0 {
                    ink::wait()
                } else {
                    ink::muted()
                }),
        );
    }

    card().p(px(12.)).bg(ink::window).child(
        row()
            .gap(px(12.))
            .items_center()
            .child(body_col)
            .child(actions_row),
    )
}

pub(crate) fn render(store: Store) -> View {
    let active_filter = signal(MonitorFilter::All);
    let close = move || store.desktop.agents_monitor.set(false);

    let all_entries = computed(move || store.instances.with(|list| project_agents(list)));
    let summary = computed(move || MonitorSummary::from_entries(&all_entries.get()));
    let visible = computed(move || filter_agents(&all_entries.get(), active_filter.get()));

    let mut filter_bar = row().gap(px(6.)).px(px(14.)).py(px(10.));
    for tab in MonitorFilter::ALL {
        let is_active = move || active_filter.get() == tab;
        filter_bar = filter_bar.child(segment(
            move || format!("{}  {}", tab.label(), summary.get().count_for(tab)),
            is_active,
            move || active_filter.set(tab),
        ));
    }
    filter_bar = filter_bar.child(view().flex_1()).child(button_sized(
        "Scan",
        Tone::Quiet,
        BtnSize::Xs,
        move || {
            store.scan();
        },
    ));

    let empty_all = move || {
        column()
            .items_center()
            .justify_center()
            .p(px(28.))
            .gap(px(10.))
            .child(title("No live Agents running"))
            .child(small(
                "Local root, child, and externally delegated Alan Agents will appear here automatically.",
            ))
            .child(
                row()
                    .pt(px(6.))
                    .gap(px(8.))
                    .child(button("Open Project", Tone::Primary, move || {
                        close();
                        store.pick_project();
                    }))
                    .child(button("Scan Hosts", Tone::Plain, move || {
                        store.scan();
                    }))
                    .child(button("Open Settings", Tone::Quiet, move || {
                        close();
                        store.open_settings();
                    })),
            )
    };

    let empty_filtered = move || {
        column()
            .items_center()
            .justify_center()
            .p(px(24.))
            .gap(px(8.))
            .child(small(move || {
                format!("No Agents in \"{}\"", active_filter.get().label())
            }))
            .child(button_sized(
                "Show All",
                Tone::Plain,
                BtnSize::Xs,
                move || active_filter.set(MonitorFilter::All),
            ))
    };

    let list_body = scroll().max_h(px(460.)).child(
        column()
            .p(px(14.))
            .gap(px(8.))
            .child(when(move || all_entries.with(Vec::is_empty), empty_all))
            .child(when(
                move || !all_entries.with(Vec::is_empty) && visible.with(Vec::is_empty),
                empty_filtered,
            ))
            .child(each(
                move || visible.get(),
                |entry: &AgentEntry| entry.row_key(),
                move |entry, _| render_card(store, entry.get()),
            )),
    );

    let panel = column()
        .w(px(680.))
        .gap(px(0.))
        .border_1()
        .border_color(ink::accent)
        .shadow(floating())
        .bg(ink::card)
        .child(
            row()
                .h(px(38.))
                .px(px(14.))
                .bg(super::surface::tag_color(true))
                .child(mono("Agents Monitor").font_weight(FontWeight::BOLD))
                .child(caption(move || {
                    let s = summary.get();
                    if s.total == 0 {
                        "0 live".into()
                    } else {
                        format!(
                            "{} live · {} needs you · {} running",
                            s.total, s.needs_you, s.running
                        )
                    }
                }))
                .child(view().flex_1())
                .child(button_sized("Esc", Tone::Quiet, BtnSize::Xs, close)),
        )
        .child(divider_h())
        .child(filter_bar)
        .child(divider_h())
        .child(list_body);

    crate::centered_layer(crate::backdrop_view().on_press(close), panel)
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
        assert_eq!(filter_agents(&entries, MonitorFilter::Running).len(), 2);

        let summary = MonitorSummary::from_entries(&entries);
        assert_eq!(summary.count_for(MonitorFilter::All), 4);
        assert_eq!(summary.count_for(MonitorFilter::NeedsYou), 2);
        assert_eq!(summary.count_for(MonitorFilter::External), 2);
        assert_eq!(summary.count_for(MonitorFilter::Running), 2);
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
            role: crate::model::Role::Assistant,
            text: "Step 1: reading files".into(),
            source: None,
            command_id: None,
            output: None,
        });
        let first = project_agents(std::slice::from_ref(&inst));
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
    fn exited_focused_process_is_not_readded_by_fallback() {
        let mut inst = make_instance("b-exit", "exited-proj", true);
        inst.snap.processes[0].status = "exited".into();
        let entries = project_agents(&[inst]);
        assert!(entries.is_empty());
    }

    #[test]
    fn escape_dismisses_agents_monitor_overlay() {
        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            let _ = crate::agent_bridge::install_agent_bridge(store);
            (view(), store)
        });
        harness.with_agent(move |_| {
            store.yield_inspect_open.set(true);
            store.open_agents_monitor();
            store.palette_open.set(true);
            crate::handle_escape(store);
            assert!(!store.palette_open.get_untracked());
            assert!(store.desktop.agents_monitor.get_untracked());
            crate::handle_escape(store);
            assert!(!store.desktop.agents_monitor.get_untracked());
            assert!(store.yield_inspect_open.get_untracked());
            crate::handle_escape(store);
            assert!(!store.yield_inspect_open.get_untracked());
        });
    }
}
