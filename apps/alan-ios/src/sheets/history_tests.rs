#![allow(clippy::unwrap_used, reason = "mounted NSH view and input assertions")]
use super::*;
use nsh_core::{
    EventKind, EventPayload, MountItem,
    geometry::{bounds, size},
};
use nsh_ui_sdk::AgentCoreHarness;
use std::sync::mpsc;

#[test]
fn switching_explains_shared_effect_and_only_the_second_tap_confirms() {
    let (tx, rx) = mpsc::channel();
    let catalog = serde_json::from_value(serde_json::json!({
        "coverage":"complete","active_project_cwd":"/private/project",
        "entries":[{"rollout_id":"id","project_cwd":"/private/project","file_name":"secret.jsonl",
        "goal_snippet":"Review draft","turn_count":1,"last_status":"completed",
        "updated_at":"2026-12-22","live":false,"has_pending_checkpoint":false,
        "has_unknown_effects":false,"corrupt_lines":0}]
    }))
    .unwrap();
    let mut harness = AgentCoreHarness::mount(move || {
        let visible = signal(false);
        on_host_event("show", move |_| visible.set(true));
        let send: ActionCallback = Arc::new(move |msg| tx.send(msg).unwrap());
        let panel = HistoryPanel::Confirm(Arc::new(catalog), "id".into());
        when(move || visible.get(), move || contents(&panel, &send))
    });
    let core = harness.core_mut();
    let viewport = bounds(Default::default(), size(px(320.), px(640.)));
    core.set_viewport(viewport.size);
    core.host_event("show", &serde_json::Value::Null);
    let mut labels = Vec::new();
    let mut targets = Vec::new();
    for item in core.commit().unwrap().items {
        match item {
            MountItem::Text { id, text, .. } => {
                let m = core.measure(id).unwrap();
                assert!(
                    bounds(m.page, m.frame.size).is_contained_within(&viewport),
                    "{text:?}"
                );
                assert!(!text.text.contains("secret.jsonl") && !text.text.contains("/private"));
                labels.push((text.text.clone(), m.page));
            }
            MountItem::Create { id, .. } if core.listens(id, EventKind::Press) => {
                let m = core.measure(id).unwrap();
                targets.push((id, bounds(m.page, m.frame.size)));
            }
            _ => (),
        }
    }
    assert!(
        labels
            .iter()
            .any(|(s, _)| s.contains("all connected devices"))
    );
    assert!(rx.try_recv().is_err());
    for (label, action) in [
        ("Cancel", HistoryAction::Cancel),
        ("Switch session", HistoryAction::Confirm("id".into())),
    ] {
        let (_, point) = labels.iter().find(|(s, _)| s == label).unwrap();
        let (id, _) = targets.iter().find(|(_, b)| b.contains(point)).unwrap();
        core.component_event(*id, EventKind::Press, &EventPayload::None);
        assert_eq!(rx.try_recv().unwrap(), UiAction::History(action));
    }
}
