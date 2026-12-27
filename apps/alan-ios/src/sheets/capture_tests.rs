//! Check the rendered destination and the actual target row actions.
#![allow(clippy::unwrap_used, reason = "headless mount and event assertions")]
use super::*;
use crate::ap_model::{CaptureTarget, WorkstreamSummary};
use crate::views::home_quick_dispatch_dock;
use nsh_core::{
    EventKind, EventPayload, MountItem,
    geometry::{bounds, size},
};
use nsh_ui_sdk::AgentCoreHarness;

#[test]
fn quick_capture_picker_routes_visible_duplicate_names_by_path() {
    let mut state = MobileUiState {
        transport_state: TransportState::Connected {
            transport_path: "relay".into(),
        },
        selected_capture_agent: Some("/agent/8".into()),
        capture_draft: "typed dictated".into(),
        ..Default::default()
    };
    state.snapshot.root_agent = state.selected_capture_agent.clone();
    for (pid, source, title) in [
        (8, TitleSource::Root, "Alan"),
        (9, TitleSource::StreamName, "Alan"),
        (10, TitleSource::StreamName, "Alan"),
        (11, TitleSource::Role, "Reviewer"),
        (12, TitleSource::ProcessId, "Agent #12"),
    ] {
        let path = format!("/agent/{pid}");
        state.snapshot.workstreams.push(WorkstreamSummary {
            title: title.into(),
            title_source: source,
            ..crate::fallback_workstream_summary(&path)
        });
        state.snapshot.capture_targets.push(CaptureTarget {
            agent_path: path,
            label: title.into(),
        });
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let mut harness = AgentCoreHarness::mount(move || {
        let state = signal(state);
        let visible = signal(false);
        on_host_event("show", move |_| visible.set(true));
        on_host_event("identity-lost", move |_| {
            state.update(|s| s.snapshot.workstreams[2].title_source = TitleSource::Role);
        });
        let open = tx.clone();
        let send: ActionCallback = Arc::new(move |action| {
            if let UiAction::SelectCaptureTarget(path) = action {
                tx.send(path.clone()).unwrap();
                state.update(|s| s.selected_capture_agent = Some(path));
            }
        });
        when(
            move || visible.get(),
            move || {
                let open = open.clone();
                vstack()
                    .w_full()
                    .h_full()
                    .child(target_rows(state, send.clone(), Arc::new(|| {})))
                    .child(home_quick_dispatch_dock(
                        move || state.with(MobileUiState::capture_label),
                        move || open.send("picker".into()).unwrap(),
                        move || state.with(|s| s.capture_draft.clone()),
                        SafeAreaInsets::default(),
                        None,
                        &send,
                    ))
            },
        )
    });
    let core = harness.core_mut();
    let viewport = bounds(Default::default(), size(px(320.), px(640.)));
    core.set_viewport(viewport.size);
    core.host_event("show", &serde_json::Value::Null);
    let mut labels = Vec::new();
    let mut buttons = Vec::new();
    for item in core.commit().unwrap().items {
        match item {
            MountItem::Text { id, text, .. } => {
                let m = core.measure(id).unwrap();
                let rect = bounds(m.page, m.frame.size);
                assert!(
                    !rect.is_empty() && rect.is_contained_within(&viewport),
                    "{text:?}"
                );
                labels.push((text.text.clone(), m.page));
            }
            MountItem::Create { id, .. } if core.listens(id, EventKind::Press) => {
                let m = core.measure(id).unwrap();
                buttons.push((id, bounds(m.page, m.frame.size)));
            }
            _ => {}
        }
    }
    assert!(
        !labels
            .iter()
            .any(|(l, _)| l == "Reviewer" || l == "Agent #12")
    );
    assert_eq!(labels.iter().filter(|(l, _)| l == "Alan").count(), 2);
    for (label, expected) in [("To", "picker"), ("#10 · Alan", "/agent/10")] {
        let (_, point) = labels.iter().find(|(l, _)| l == label).unwrap();
        let (id, _) = buttons.iter().find(|(_, r)| r.contains(point)).unwrap();
        core.component_event(*id, EventKind::Press, &EventPayload::None);
        assert_eq!(rx.try_recv().unwrap(), expected);
    }
    let updated = core.commit().unwrap();
    // The dock label at the bottom must change, not just the row in the picker.
    assert!(updated.items.iter().any(|item| matches!(item,
        MountItem::Text { id, text, .. } if text.text == "#10 · Alan"
            && core.measure(*id).unwrap().page.y.0 > 500.
    )));
    core.host_event("identity-lost", &serde_json::Value::Null);
    assert!(
        core.commit()
            .unwrap()
            .items
            .iter()
            .any(|item| matches!(item,
                MountItem::Text { id, text, .. } if text.text == "Destination unavailable"
                    && core.measure(*id).unwrap().page.y.0 > 500.
            ))
    );
}
