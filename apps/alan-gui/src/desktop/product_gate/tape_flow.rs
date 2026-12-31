use super::*;
use crate::{
    model::{ActionReceipt, parse_tape_frames},
    work::ProjectRoot,
};

fn mount(
    actions: Vec<ActionReceipt>,
    setup: impl FnOnce(&mut crate::client::Snapshot) + 'static,
) -> (nsh_ui_sdk::AgentCoreHarness, (Store, ElementRef)) {
    let (mut h, pair) = nsh_ui_sdk::AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        let mut i = crate::agent_bridge::tests::mock_live_instance("A", "/agent/8", "/agent/8");
        i.snap.project_root = Some(ProjectRoot {
            boot_id: "A".into(),
            root_pid: 8,
            root_rollout_id: None,
            project_key: "p".into(),
        });
        i.snap.tape_frames = parse_tape_frames(
            br#"{"kind":"message","role":"user","content":"Check the layout"}"#,
            20,
        );
        i.snap.actions = actions;
        setup(&mut i.snap);
        store.instances.set(vec![i]);
        store.open_agent("A".into(), "/agent/8".into());
        let panel = element_ref();
        let show = signal(false);
        on_host_event("read", move |_| show.set(true));
        let body = when(move || show.get(), move || crate::tape_view::render(store));
        (
            view()
                .w(px(720.))
                .h(px(630.))
                .element_ref(&panel)
                .child(body),
            (store, panel),
        )
    });
    h.core_mut().host_event("read", &serde_json::Value::Null);
    (h, pair)
}

#[test]
fn solo_root_keeps_unlinked_reads_out_of_the_input_until_requested() {
    let read = ActionReceipt::from_files("a1", "read", "completed", r#"{"title":"earlier.txt"}"#);
    let (mut h, (_, panel)) = mount(vec![read], |s| s.action_count = 1);
    let show = find_press(&mut h, "▸ 1 unlinked action", 0);
    let before = panel_text(&mut h, panel);
    assert!(
        before.contains("Check the layout") && !before.contains("earlier.txt"),
        "{before}"
    );
    show(&mut h);
    let after = panel_text(&mut h, panel);
    assert!(
        after.contains("earlier.txt") && after.contains("Check the layout"),
        "{after}"
    );
}
