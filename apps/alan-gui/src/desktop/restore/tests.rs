use super::*;

#[test]
fn root_alias_draft_never_moves_to_an_independent_history_slot() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store
            .desktop
            .owner
            .set(Target::Agent("boot".into(), "/agent/root".into()));
        store.draft.set("for root".into());
        assert_eq!(
            store
                .draft_and_stage_for_agent("boot", "/agent/1", true, "conversation")
                .0,
            "for root"
        );
        assert!(
            store
                .draft_and_stage_for_agent("boot", "/agent/2", false, "conversation")
                .0
                .is_empty()
        );
        store.restore_draft(
            Target::Agent("boot".into(), "/agent/2".into()),
            "unsent".into(),
            vec![],
        );
        assert_eq!(
            store
                .draft_and_stage_for_agent("boot", "/agent/2", false, "conversation")
                .0,
            "unsent"
        );
        assert_eq!(store.draft.get(), "for root");
    });
}
