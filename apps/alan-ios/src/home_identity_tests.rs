//! Exercise the visible Home list and its real row handlers at phone width.
#![allow(clippy::unwrap_used, reason = "test harness assertions")]

use std::{collections::BTreeSet, sync::Arc};

use nsh_core::geometry::{bounds, size};
use nsh_core::{EventKind, EventPayload, MountItem, prelude::*};
use nsh_ui_sdk::AgentCoreHarness;

use crate::ap_model::{
    MobileSnapshot, TapeEntry, TitleSource, WorkstreamActivity, WorkstreamSummary,
};
use crate::remote_client::TransportState;
use crate::views::{MobileUiState, effective_safe_area_insets, home_list_view};

const ROOT: &str = "/agent/8";

fn row(pid: u64, title_source: TitleSource, title: &str) -> WorkstreamSummary {
    WorkstreamSummary {
        title: title.into(),
        title_source,
        ..crate::fallback_workstream_summary(&format!("/agent/{pid}"))
    }
}

fn home() -> MobileUiState {
    MobileUiState {
        host_label: "Lab".into(),
        transport_state: TransportState::Connected {
            transport_path: "relay".into(),
        },
        snapshot: MobileSnapshot {
            root_agent: Some(ROOT.into()),
            workstreams: vec![row(8, TitleSource::Root, "Alan")],
            ..Default::default()
        },
        selected_capture_agent: Some(ROOT.into()),
        ..Default::default()
    }
}

fn render(state: MobileUiState) -> (BTreeSet<String>, BTreeSet<String>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let selected = tx.clone();
    let open = Arc::new(move |path| tx.send(path).unwrap());
    let mut harness = AgentCoreHarness::mount(move || {
        let visible = signal(false);
        on_host_event("home", move |_| visible.set(true));
        let list = move || {
            home_list_view(
                &state.snapshot.workstreams,
                &state.home_feedback(),
                &state.host_label,
                false,
                &BTreeSet::new(),
                effective_safe_area_insets(EdgeInsets::default(), true),
                Arc::new(|_| {}),
                open.clone(),
                Arc::new(|| {}),
                Arc::new(|| {}),
                Arc::new(|| {}),
                &state.machines,
                {
                    let selected = selected.clone();
                    Arc::new(move |action| {
                        if let crate::controller::UiAction::SelectMachine(peer) = action {
                            selected.send(peer).unwrap();
                        }
                    })
                },
            )
        };
        scroll()
            .w_full()
            .h_full()
            .child(when(move || visible.get(), list))
    });
    let core = harness.core_mut();
    let viewport = bounds(Default::default(), size(px(320.), px(640.)));
    core.set_viewport(viewport.size);
    core.host_event("home", &serde_json::Value::Null);
    let mut labels = BTreeSet::new();
    for item in core.commit().unwrap().items {
        let (id, label) = match item {
            MountItem::Text { id, text, .. } => (id, Some(text.text.clone())),
            MountItem::Create { id, .. } if core.listens(id, EventKind::Press) => (id, None),
            _ => continue,
        };
        let m = core.measure(id).unwrap();
        let rect = bounds(m.page, m.frame.size);
        if rect.is_empty() || !rect.is_contained_within(&viewport) {
            continue;
        }
        if let Some(label) = label {
            labels.insert(label);
        } else {
            core.component_event(id, EventKind::Press, &EventPayload::None);
        }
    }
    (labels, rx.try_iter().collect())
}

#[test]
fn quiet_root_has_no_row_but_missing_model_is_visible() {
    let state = home();
    assert!(crate::mascot::should_animate_state(&state));
    assert!(crate::mascot::hero_screen_key(&state).is_some());
    let (labels, opened) = render(state);
    assert!(labels.contains("Alan history"));
    assert!(!labels.contains("Alan") && !labels.contains("Personal") && !opened.contains(ROOT));
    let mut state = home();
    state.snapshot.workstreams[0].no_model = true;
    assert!(render(state).0.iter().any(|s| s.contains("No model")));
}

#[test]
fn history_draft_approval_or_running_turn_keeps_root_reachable() {
    let [mut history, mut draft, mut approval, mut running] = [home(), home(), home(), home()];
    let message = TapeEntry::Assistant { text: "OK".into() };
    history.tape_by_agent.insert(ROOT.into(), vec![message]);
    draft.guidance_drafts.insert(ROOT.into(), "draft".into());
    approval.snapshot.workstreams[0].pending_yield_count = 1;
    running.snapshot.workstreams[0].activity = WorkstreamActivity::Running;
    for state in [history, draft, approval, running] {
        let (labels, opened) = render(state);
        assert!(labels.contains("Alan"), "{labels:?}");
        assert!(opened.contains(ROOT), "{opened:?}");
    }
}

#[test]
fn named_work_and_subagent_are_visible_together() {
    let mut state = home();
    state.snapshot.workstreams.extend([
        row(9, TitleSource::StreamName, "Project"),
        row(10, TitleSource::Role, "Reviewer"),
    ]);
    let (labels, _) = render(state);
    for label in ["Agents", "Reviewer", "Project"] {
        assert!(labels.contains(label), "{labels:?}");
    }
}

#[test]
fn same_name_keeps_both_destinations_and_offline_history_visible() {
    let mut state = home();
    state.transport_state = TransportState::Offline {
        reason: "lost".into(),
    };
    state
        .snapshot
        .workstreams
        .push(row(9, TitleSource::StreamName, "Alan"));
    assert!(crate::mascot::hero_screen_key(&state).is_none());
    let (labels, opened) = render(state);
    for title in ["Alan", "#9 · Alan", "Last known"] {
        assert!(labels.contains(title), "{labels:?}");
    }
    assert_eq!(
        opened,
        BTreeSet::from([ROOT.to_string(), "/agent/9".to_string()])
    );
}

#[test]
fn external_progress_keeps_an_idle_root_reachable_without_faking_a_turn() {
    let mut state = home();
    state.snapshot.workstreams[0].delegation = Some(crate::ap_model::ExternalAccess::Allowed(4));
    state.snapshot.workstreams[0].external_progress = Some("Checks complete".into());
    let (labels, opened) = render(state);
    assert!(labels.contains("External · Checks complete"), "{labels:?}");
    assert!(opened.contains(ROOT));
    assert!(!labels.contains("Live"));
}

#[test]
fn narrow_home_shows_both_peer_updates_and_only_switches_to_the_other_host() {
    let mut state = home();
    for (peer, line) in [("Mac", "Built package"), ("Cloud", "Reading logs")] {
        state.machines.push(crate::machines::MachineRow {
            peer: peer.into(),
            label: peer.into(),
            status: crate::machines::MachineStatus::Online,
            progress: vec![(false, line.into())],
        });
    }
    state.snapshot.workstreams[0].delegation = Some(crate::ap_model::ExternalAccess::Allowed(1));
    state.snapshot.workstreams[0].external_progress = Some("Built package".into());
    let (labels, actions) = render(state);
    assert!(
        !labels.contains("Built package"),
        "Do not duplicate active progress"
    );
    for line in [
        "Mac",
        "✓",
        "Cloud",
        "External · Built package",
        "Reading logs",
    ] {
        assert!(labels.contains(line), "{labels:?}");
    }
    assert_eq!(
        actions,
        BTreeSet::from(["Cloud".to_owned(), ROOT.to_string()])
    );
}

#[test]
fn reconnect_keeps_add_machine_open_before_and_after_paste() {
    use crate::{ActiveSheet, idle_settings, should_auto_dismiss_host_settings};
    let mut s = home();
    let dismiss = |s: &MobileUiState, manual| {
        should_auto_dismiss_host_settings(
            true,
            s,
            idle_settings(ActiveSheet::HostSettings, manual, s),
        )
    };
    assert!(dismiss(&s, false));
    assert!(!dismiss(&s, true));
    s.pairing_token_draft = "in progress".into();
    assert!(!dismiss(&s, false));
    assert!(!dismiss(&s, true));
}

#[test]
fn workstream_actions_follow_activity_and_drafts_independently_of_permissions() {
    use crate::ap_model::ExternalAccess;
    let mut s = home();
    let menu = s.action_menu(ROOT);
    assert_eq!(menu, Some((WorkstreamActivity::Idle, None)));
    for control in [
        ExternalAccess::Allowed(5),
        ExternalAccess::Revoked(6),
        ExternalAccess::Waiting,
    ] {
        s.snapshot.workstreams[0].delegation = Some(control);
        assert_eq!(s.action_menu(ROOT), menu);
        assert_eq!(s.client_access().len(), 1);
    }
    s.guidance_drafts.insert(ROOT.into(), "later".into());
    assert_eq!(s.action_menu(ROOT), menu);
    s.snapshot.workstreams[0].activity = WorkstreamActivity::Running;
    assert_eq!(
        s.action_menu(ROOT),
        Some((WorkstreamActivity::Running, Some("later".into())))
    );
    s.snapshot.workstreams[0].pending_yield_count = 1;
    assert_eq!(
        s.action_menu(ROOT),
        Some((WorkstreamActivity::Running, None))
    );
    s.transport_state = TransportState::Connecting;
    assert!(s.action_menu(ROOT).is_none());
    assert!(s.client_access().is_empty());
    s.transport_state = home().transport_state;
    s.snapshot.workstreams.clear();
    assert!(s.action_menu(ROOT).is_none());
}
