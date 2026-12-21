use super::*;
use crate::agent_bridge::tests::mock_live_instance;
use nsh_ui_sdk::AgentCoreHarness;

#[test]
fn namespace_reference_returns_to_the_original_draft_without_submitting() {
    let (mut h, store) = AgentCoreHarness::mount_with(|| {
        let s = Store::new();
        crate::desktop::install(s);
        (crate::workbench_root(s), s)
    });
    h.with_agent(move |_| {
        store.instances.set(vec![
            mock_live_instance("a", "/agent/8", "/agent/8"),
            mock_live_instance("b", "/agent/8", "/agent/8"),
        ]);
        store.select_instance("a");
    });
    h.with_agent(move |_| {
        store.draft.set("Explain".into());
        store.browse_active("/mnt/work");
        let page = store.desktop.board.with_untracked(|b| b.active);
        store.open_tile(Target::Agent("a".into(), "/agent/9".into()), false);
        assert_eq!(
            store.active_target(),
            Some(Target::Agent("a".into(), "/agent/9".into()))
        );
        store.browse_from(page, "a".into(), "/mnt/work/lib.sh".into());
        store.apply_page(
            "a".into(),
            2,
            PageContent::File(FsPreview {
                path: "/mnt/work/lib.sh".into(),
                content: "one\ntwo\nthree".into(),
                truncated: false,
            }),
        );
        store.desktop.pages.update(|m| {
            if let Some(p) = m.get_mut("a") {
                p.lines = Some((3, 2));
            }
        });
    });
    h.with_agent(move |_| {
        store.palette_open.set(true);
        store.ask_alan();
        assert!(store.draft.get().is_empty()); // The second Agent has its own draft.
        store.palette_open.set(false);
        store.select_instance("b");
    });
    h.with_agent(move |_| {
        store.draft.set("Unrelated".into());
        store.open_tile(Target::Namespace("a".into()), false);
    });
    h.with_agent(move |_| store.ask_alan());
    h.with_agent(move |_| {
        assert_eq!(
            store.active_target(),
            Some(Target::Agent("a".into(), "/agent/8".into()))
        );
        assert_eq!(store.draft.get(), "Explain @/mnt/work/lib.sh:2-3 ");
        store.draft.set("!echo".into());
        store.open_tile(Target::Namespace("a".into()), false);
        store.ask_alan();
        assert_eq!(store.draft.get(), "!echo");
        assert!(store.stage_obscured());
        store.select_instance("b");
    });
    h.with_agent(move |_| assert_eq!(store.draft.get(), "Unrelated"));
}
