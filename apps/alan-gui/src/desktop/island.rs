//! Centered `Alan` Dynamic Island and unified anchored Island Drawer.
//!
//! Unifies the dead-center `Alan` wordmark + live status controls
//! in the 40pt System Bar with the anchored floating Yield Strip (Mode A) and
//! minimalist Needs You + Live Agents Drawer (Mode B). All status counts are
//! projected globally across every live instance and are never filtered by the
//! top-left Namespace switcher.

mod bar;
mod drawer;
mod yield_strip;

pub(crate) use bar::bar_island;
pub(crate) use drawer::island_overlay;

use super::agents_monitor::MonitorSummary;
use crate::{
    remote::{RemoteState, short_node_id},
    state::{Store, preview},
    workstation::{WorkstationPlacement, WorkstationState},
};

/// Explicit visual state of the centered `Alan` Dynamic Island.
///
/// Derived globally from all live instances via `agents_monitor::summarize`,
/// never filtered by the top-left Namespace switcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IslandVisualState {
    /// Zero pending decisions, zero running agents, and zero held/paused agents.
    /// Renders with maximum restraint as just the centered `Alan` wordmark.
    Quiet,
    /// Zero pending decisions, with at least one running or held/paused agent.
    /// Expands the right activity wing while keeping `Alan` pinned at center.
    Active {
        running: usize,
        held_or_paused: usize,
    },
    /// At least one agent needs human attention (Yield or permission grant).
    /// Expands the amber left wing, keeping `Alan` pinned at center, with an
    /// optional right wing when other agents are also running.
    NeedsYou {
        needs_you: usize,
        running: usize,
        held_or_paused: usize,
    },
}

impl IslandVisualState {
    /// Number of agents currently awaiting human attention (left amber wing).
    pub(crate) fn needs_you_count(self) -> usize {
        match self {
            Self::NeedsYou { needs_you, .. } => needs_you,
            Self::Quiet | Self::Active { .. } => 0,
        }
    }

    /// Activity count shown in the right wing (`running` takes precedence over `held_or_paused`).
    pub(crate) fn right_wing_count(self) -> usize {
        match self {
            Self::Active { running, .. } if running > 0 => running,
            Self::Active { held_or_paused, .. } => held_or_paused,
            Self::NeedsYou { running, .. } => running,
            Self::Quiet => 0,
        }
    }

    /// True when the right status wing represents actively running agents
    /// rather than held/paused agents.
    pub(crate) fn is_running_dot(self) -> bool {
        match self {
            Self::Active { running, .. } | Self::NeedsYou { running, .. } => running > 0,
            Self::Quiet => false,
        }
    }
}

/// Compact tabular numeral for a graphic-first Island wing (`""`, `"1"`, …, `"99+"`).
pub(crate) fn format_compact_count(count: usize) -> String {
    match count {
        0 => String::new(),
        1..=99 => count.to_string(),
        _ => "99+".to_string(),
    }
}

/// Deterministic width in points for a graphic-first wing (`0.0` when collapsed).
pub(crate) fn wing_width_for_count(count: usize) -> f32 {
    match count {
        0 => 0.0,
        1..=9 => 36.0,
        10..=99 => 42.0,
        _ => 48.0,
    }
}

/// Symmetric exterior balance spacer widths `(left_spacer, right_spacer)` that
/// guarantee `left_spacer + left_w == right_w + right_spacer`, pinning the
/// center `Alan` wordmark at exact window midpoint (`0.0px` horizontal drift)
/// across every state and animation commit.
pub(crate) fn balance_spacers(left_w: f32, right_w: f32) -> (f32, f32) {
    ((right_w - left_w).max(0.0), (left_w - right_w).max(0.0))
}

/// Pure classifier mapping a global [`MonitorSummary`] onto one of the three
/// Dynamic Island visual states.
pub(crate) fn classify_island_state(summary: MonitorSummary) -> IslandVisualState {
    if summary.needs_you > 0 {
        IslandVisualState::NeedsYou {
            needs_you: summary.needs_you,
            running: summary.running,
            held_or_paused: summary.held_or_paused,
        }
    } else if summary.running > 0 || summary.held_or_paused > 0 {
        IslandVisualState::Active {
            running: summary.running,
            held_or_paused: summary.held_or_paused,
        }
    } else {
        IslandVisualState::Quiet
    }
}

/// Accessible label and tooltip string for the Dynamic Island status wings.
pub(crate) fn island_accessible_label(summary: MonitorSummary) -> String {
    summary.tooltip_text()
}

/// Pure host-badge resolver for a live instance `boot_id`.
///
/// Returns `Some(device_label)` for an attached Alan Anywhere peer,
/// `Some("Local VM")` for the Local Persistent VM Workstation, and `None` for
/// local Host-Native instances so single-machine views stay clutter-free.
pub(crate) fn host_label_for_boot(
    remote: &RemoteState,
    workstation: &WorkstationState,
    boot_id: &str,
) -> Option<String> {
    if boot_id.is_empty() {
        return None;
    }
    if let Some(att) = remote.attachment_for_boot(boot_id) {
        let label = att.device_label.trim();
        return Some(if label.is_empty() {
            short_node_id(&att.peer_id)
        } else {
            label.to_string()
        });
    }
    if workstation.owns_boot(boot_id) {
        return Some(WorkstationPlacement::LocalVm.short_label().to_string());
    }
    None
}

/// Reactive host-badge resolver reading `store.remote` and `store.workstation`.
pub(crate) fn host_label_for_instance(store: Store, boot_id: &str) -> Option<String> {
    store.remote.with(|remote| {
        store
            .workstation
            .with(|workstation| host_label_for_boot(remote, workstation, boot_id))
    })
}

/// The floating preview only considers undismissed requests from background windows.
pub(crate) fn notification<'a>(
    pending: &'a [crate::state::Attention],
    dismissed: &[String],
) -> Option<&'a crate::state::Attention> {
    pending.iter().find(|a| !dismissed.contains(&a.identity()))
}

/// Compact `[1/N]` Yield cycling readout.
pub(crate) fn format_yield_counter(index: usize, total: usize) -> String {
    format!("{}/{}", index + 1, total)
}

/// Heading text for a pending Yield card (inspect mode shows exact agent path;
/// collapsed mode previews the request title).
pub(crate) fn format_yield_heading(
    instance_label: &str,
    agent: &str,
    title: &str,
    inspect_open: bool,
) -> String {
    if inspect_open {
        format!("{instance_label} · {agent}")
    } else {
        format!("{instance_label} · {}", preview(title, 64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        components::column,
        remote::{RemoteAttachPhase, RemoteAttachmentEntry},
        workstation::WorkstationStatusReport,
    };
    use nsh_core::prelude::*;

    #[test]
    fn classify_island_state_covers_quiet_running_paused_and_needs_you() {
        let empty = MonitorSummary::default();
        let quiet = classify_island_state(empty);
        assert_eq!(quiet, IslandVisualState::Quiet);
        assert_eq!(quiet.needs_you_count(), 0);
        assert_eq!(quiet.right_wing_count(), 0);
        assert!(!quiet.is_running_dot());
        assert_eq!(
            island_accessible_label(empty),
            "Agents Monitor · No live Agents"
        );

        let idle_only = MonitorSummary {
            total: 2,
            ..Default::default()
        };
        assert_eq!(classify_island_state(idle_only), IslandVisualState::Quiet);
        assert_eq!(
            island_accessible_label(idle_only),
            "Agents Monitor · 2 live"
        );

        let running = MonitorSummary {
            total: 3,
            running: 2,
            ..Default::default()
        };
        let running_state = classify_island_state(running);
        assert_eq!(
            running_state,
            IslandVisualState::Active {
                running: 2,
                held_or_paused: 0,
            }
        );
        assert_eq!(running_state.needs_you_count(), 0);
        assert_eq!(running_state.right_wing_count(), 2);
        assert!(running_state.is_running_dot());
        assert_eq!(
            island_accessible_label(running),
            "Agents Monitor · 3 live · 2 running"
        );

        let paused = MonitorSummary {
            total: 1,
            held_or_paused: 1,
            ..Default::default()
        };
        let paused_state = classify_island_state(paused);
        assert_eq!(
            paused_state,
            IslandVisualState::Active {
                running: 0,
                held_or_paused: 1,
            }
        );
        assert_eq!(paused_state.needs_you_count(), 0);
        assert_eq!(paused_state.right_wing_count(), 1);
        assert!(!paused_state.is_running_dot());
        assert_eq!(
            island_accessible_label(paused),
            "Agents Monitor · 1 live · 1 held/paused"
        );

        let needs_one = MonitorSummary {
            total: 1,
            needs_you: 1,
            ..Default::default()
        };
        let needs_one_state = classify_island_state(needs_one);
        assert_eq!(
            needs_one_state,
            IslandVisualState::NeedsYou {
                needs_you: 1,
                running: 0,
                held_or_paused: 0,
            }
        );
        assert_eq!(needs_one_state.needs_you_count(), 1);
        assert_eq!(needs_one_state.right_wing_count(), 0);
        assert_eq!(
            island_accessible_label(needs_one),
            "Agents Monitor · 1 live · 1 needs you"
        );

        let needs_and_running = MonitorSummary {
            total: 4,
            needs_you: 2,
            running: 2,
            external: 1,
            held_or_paused: 0,
        };
        let combined = classify_island_state(needs_and_running);
        assert_eq!(
            combined,
            IslandVisualState::NeedsYou {
                needs_you: 2,
                running: 2,
                held_or_paused: 0,
            }
        );
        assert_eq!(combined.needs_you_count(), 2);
        assert_eq!(combined.right_wing_count(), 2);
        assert!(combined.is_running_dot());
        assert_eq!(
            island_accessible_label(needs_and_running),
            "Agents Monitor · 4 live · 2 needs you · 2 running · 1 external"
        );

        let needs_and_paused = MonitorSummary {
            total: 2,
            needs_you: 1,
            running: 0,
            held_or_paused: 1,
            external: 0,
        };
        let np_state = classify_island_state(needs_and_paused);
        assert_eq!(np_state.needs_you_count(), 1);
        assert_eq!(np_state.right_wing_count(), 0);
    }

    #[test]
    fn balance_spacers_pin_wordmark_at_exact_center_across_all_wing_combinations() {
        assert_eq!(format_compact_count(0), "");
        assert_eq!(format_compact_count(1), "1");
        assert_eq!(format_compact_count(42), "42");
        assert_eq!(format_compact_count(120), "99+");

        for (left_count, right_count) in [
            (0, 0),
            (0, 1),
            (0, 12),
            (1, 0),
            (1, 1),
            (12, 2),
            (3, 105),
            (100, 100),
        ] {
            let lw = wing_width_for_count(left_count);
            let rw = wing_width_for_count(right_count);
            let (ls, rs) = balance_spacers(lw, rw);
            assert!(ls >= 0.0 && rs >= 0.0);
            assert!(
                ls == 0.0 || rs == 0.0,
                "at most one side needs balance padding"
            );
            assert_eq!(
                ls + lw,
                rw + rs,
                "wordmark center must have 0.0px drift for ({left_count}, {right_count})"
            );
        }
    }

    #[test]
    fn host_label_for_boot_distinguishes_native_local_vm_and_remote_peers() {
        let mut remote = RemoteState::default();
        remote.attachments.push(RemoteAttachmentEntry {
            peer_id: "peer-abcdef1234567890".into(),
            device_label: "Mac Mini".into(),
            phase: RemoteAttachPhase::Attached {
                boot_id: "boot-remote-1".into(),
                lease_id: "lease-1".into(),
                entry_pid: 1,
                transport_path: "/tmp/remote.sock".into(),
            },
        });
        remote.attachments.push(RemoteAttachmentEntry {
            peer_id: "node-1234567890abcdef".into(),
            device_label: "   ".into(),
            phase: RemoteAttachPhase::Reconnecting {
                boot_id: Some("boot-remote-blank".into()),
                lease_id: "lease-2".into(),
            },
        });

        let workstation = WorkstationState {
            status: Some(WorkstationStatusReport {
                boot_id: Some("boot-vm-1".into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        assert_eq!(host_label_for_boot(&remote, &workstation, ""), None);
        assert_eq!(
            host_label_for_boot(&remote, &workstation, "boot-local-native"),
            None
        );
        assert_eq!(
            host_label_for_boot(&remote, &workstation, "boot-vm-1").as_deref(),
            Some("Local VM")
        );
        assert_eq!(
            host_label_for_boot(&remote, &workstation, "boot-remote-1").as_deref(),
            Some("Mac Mini")
        );
        assert_eq!(
            host_label_for_boot(&remote, &workstation, "boot-remote-blank").as_deref(),
            Some("node-1234567…")
        );
    }

    #[test]
    fn yield_strip_visibility_and_formatting_match_contract() {
        let mut inst =
            crate::agent_bridge::tests::mock_live_instance("other", "/agent/3", "/agent/3");
        inst.snap.requests = ["a", "b"]
            .into_iter()
            .map(|id| {
                crate::model::PendingRequest::from_files(id, "confirmation", "Continue?", "{}")
            })
            .collect();
        let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        h.with_agent(move |_| {
            store.instances.set(vec![inst]);
            let items = store.background_attention();
            assert_eq!(items.len(), 2);
            let mut hidden = Vec::new();
            for item in &items {
                assert_eq!(notification(&items, &hidden), Some(item));
                hidden.push(item.identity());
            }
            assert!(notification(&items, &hidden).is_none());
            assert_eq!(store.attention().len(), 2);
        });
        assert_eq!(format_yield_counter(0, 3), "1/3");
        assert_eq!(format_yield_counter(2, 3), "3/3");
        assert_eq!(
            format_yield_heading("alan", "/agent/7", "Approve shell command", false),
            "alan · Approve shell command"
        );
        assert_eq!(
            format_yield_heading("alan", "/agent/7", "Approve shell command", true),
            "alan · /agent/7"
        );
    }

    #[test]
    fn reviewing_a_background_item_does_not_roll_over_to_an_unreviewed_request() {
        let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            let _ = crate::agent_bridge::install_agent_bridge(store);
            let mut inst =
                crate::agent_bridge::tests::mock_live_instance("other", "/agent/3", "/agent/3");
            inst.snap.observed = Some(std::time::Instant::now());
            inst.snap.requests_complete = true;
            inst.snap.requests = ["a", "b"]
                .into_iter()
                .map(|id| {
                    crate::model::PendingRequest::from_files(id, "confirmation", "Continue?", "{}")
                })
                .collect();
            store.instances.set(vec![inst]);
            (island_overlay(store), store)
        });
        h.with_agent(move |_| {
            let request = store.background_attention().remove(0);
            store.review_yield(&request);
        });
        h.with_agent(move |_| {
            assert!(store.desktop.agents_monitor.get());
            assert!(store.yield_inspect_open.get());
            let selected = store.current_yield().unwrap().2;
            store
                .instances
                .update(|v| v[0].snap.requests.retain(|r| r.id != selected.request.id));
            let mut intents = store.record_intents();
            assert!(!store.respond(&selected, "approve"));
            assert!(intents.try_recv().is_err());
            store.review_yield(&selected);
        });
        h.with_agent(move |_| {
            assert!(store.desktop.agents_monitor.get());
            assert!(!store.yield_inspect_open.get());
            assert_eq!(store.attention().len(), 1);
            let last = store.attention().remove(0);
            store.review_yield(&last);
            assert!(store.respond(&last, "reject"));
            assert!(!store.desktop.agents_monitor.get());
        });
    }

    #[test]
    fn switching_wings_changes_filter_without_closing_or_changing_scope() {
        use crate::desktop::agents_monitor::MonitorFilter::{NeedsYou, Running};
        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            (
                column()
                    .child(bar_island(store))
                    .child(island_overlay(store)),
                store,
            )
        });
        use crate::desktop::scope::{HostScope, NamespaceScope};
        let local = || NamespaceScope::Host(HostScope::LocalNative);
        harness.with_agent(move |_| {
            store.desktop.scope.set(local());
            store.toggle_monitor_filter(NeedsYou);
        });
        harness.with_agent(move |_| {
            assert!(store.desktop.agents_monitor.get());
            assert_eq!(store.desktop.monitor_filter.get(), NeedsYou);
            store.yield_inspect_open.set(true);
            store.toggle_monitor_filter(Running);
            assert!(!store.yield_inspect_open.get());
        });
        harness.with_agent(move |_| {
            assert!(store.desktop.agents_monitor.get());
            assert_eq!(store.desktop.monitor_filter.get(), Running);
            assert_eq!(store.desktop.scope.get(), local());
            store.toggle_monitor_filter(Running);
            assert!(!store.desktop.agents_monitor.get());
        });
    }

    #[test]
    fn island_views_mount_cleanly_with_host_badge_signals() {
        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            let _ = crate::agent_bridge::install_agent_bridge(store);
            let root = column()
                .child(bar_island(store))
                .child(island_overlay(store));
            (root, store)
        });
        harness.with_agent(move |_| {
            store.workstation.update(|w| {
                w.status = Some(WorkstationStatusReport {
                    boot_id: Some("boot-vm".into()),
                    ..Default::default()
                });
            });
            store.remote.update(|r| {
                r.apply_attach_ready(
                    "peer-studio",
                    "Mac Studio",
                    "boot-studio".into(),
                    "lease-9".into(),
                    1,
                    "/tmp/studio.sock".into(),
                );
            });
            assert_eq!(host_label_for_instance(store, "boot-local"), None);
            assert_eq!(
                host_label_for_instance(store, "boot-vm").as_deref(),
                Some("Local VM")
            );
            assert_eq!(
                host_label_for_instance(store, "boot-studio").as_deref(),
                Some("Mac Studio")
            );

            // Toggle expanded Island drawer open and closed cleanly.
            assert!(!store.desktop.agents_monitor.get_untracked());
            store.toggle_monitor_filter(crate::desktop::agents_monitor::MonitorFilter::All);
            assert!(store.desktop.agents_monitor.get_untracked());
            store.toggle_monitor_filter(crate::desktop::agents_monitor::MonitorFilter::All);
            assert!(!store.desktop.agents_monitor.get_untracked());
        });
    }
}
