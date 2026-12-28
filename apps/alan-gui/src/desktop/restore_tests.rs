use super::*;

#[test]
fn resumed_draft_stays_separate_from_root_during_composer_transfer() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        (view(), store)
    });
    harness.with_agent(move |_| {
        store
            .desktop
            .owner
            .set(Target::Agent("boot".into(), "/agent/root".into()));
        store.draft.set("for root".into());
        let text = |agent, primary| {
            store
                .draft_and_stage_for_agent("boot", agent, primary, "conversation")
                .0
        };
        assert_eq!(text("/agent/1", true), "for root");
        assert!(text("/agent/2", false).is_empty());
        store.draft.set(String::new());
        let mock = crate::agent_bridge::tests::mock_live_instance;
        store
            .instances
            .set(vec![mock("boot", "/agent/1", "/agent/1")]);
        store.focus_agent("boot", "/agent/2".into());
        store.restore_draft(
            Target::Agent("boot".into(), "/agent/2".into()),
            "unsent".into(),
            vec![],
        );
        assert_eq!(text("/agent/2", false), "unsent");
        assert!(store.draft.get().is_empty());
    });
    harness.with_agent(move |_| assert_eq!(store.draft.get(), "unsent"));
}
