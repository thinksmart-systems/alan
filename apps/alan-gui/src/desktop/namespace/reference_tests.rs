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
        let mut a = mock_live_instance("a", "/agent/8", "/agent/8");
        a.snap.processes = [8, 9]
            .map(|pid| crate::model::ProcessNode {
                pid,
                agent_path: format!("/agent/{pid}"),
                parent_pid: None,
                status: "running".into(),
                title: format!("Agent {pid}"),
            })
            .into();
        store
            .instances
            .set(vec![a, mock_live_instance("b", "/agent/8", "/agent/8")]);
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
    let mut rx = h.with_agent(move |_| store.record_intents());
    let mut answer = |paths: &[&str]| {
        let (key, path, reply) = loop {
            match rx.try_recv().unwrap() {
                Intent::FocusAgent { .. } => continue,
                Intent::ReferenceTargets {
                    key, path, reply, ..
                } => break (key, path, reply),
                other => panic!("unexpected operation: {other:?}"),
            }
        };
        assert_eq!((key.as_str(), path.as_str()), ("a", "/mnt/work/lib.sh"));
        reply
            .send(paths.iter().map(|p| p.to_string()).collect())
            .unwrap();
    };
    h.with_agent(move |_| store.ask_alan());
    answer(&["/agent/8"]);
    h.flush_tasks();
    h.with_agent(move |_| {
        assert_eq!(
            store.active_target(),
            Some(Target::Agent("a".into(), "/agent/8".into()))
        );
        assert_eq!(store.draft.get(), "Explain");
        let scope8 = crate::canvas::target_scope_key(&Target::Agent("a".into(), "/agent/8".into()));
        assert_eq!(
            store
                .composer_chips
                .with(|c| c.compose_payload(&scope8, &store.draft.get())),
            "Explain @/mnt/work/lib.sh:2-3"
        );
        store.draft.set("!echo".into());
        store.open_tile(Target::Namespace("a".into()), false);
        store.ask_alan();
    });
    answer(&["/agent/8"]);
    h.flush_tasks();
    h.with_agent(move |_| {
        assert_eq!(store.draft.get(), "!echo");
        store.add_reference("a", Some(Target::Agent("a".into(), "/agent/9".into())));
    });
    answer(&["/agent/8"]);
    h.flush_tasks();
    h.with_agent(move |_| {
        assert!(store.stage_obscured());
        store.add_reference("a", Some(Target::Agent("a".into(), "/agent/9".into())));
    });
    answer(&["/agent/9"]);
    h.flush_tasks();
    h.with_agent(move |_| {
        assert_eq!(
            store.active_target(),
            Some(Target::Agent("a".into(), "/agent/9".into()))
        );
        assert_eq!(store.draft.get(), "");
        let scope9 = crate::canvas::target_scope_key(&Target::Agent("a".into(), "/agent/9".into()));
        assert_eq!(
            store
                .composer_chips
                .with(|c| c.compose_payload(&scope9, &store.draft.get())),
            "@/mnt/work/lib.sh:2-3"
        );
        store.open_tile(Target::Namespace("a".into()), false);
        store.add_reference("a", None);
        assert!(matches!(store.active_target(), Some(Target::Blank(_))));
        let id = store.desktop.board.with_untracked(|b| b.active.unwrap());
        let draft_scope = crate::canvas::draft_scope_key(id);
        assert_eq!(
            store
                .composer_chips
                .with(|c| c.compose_payload(&draft_scope, "")),
            "@/mnt/work/lib.sh:2-3"
        );
        assert!(store.stage_obscured());
        store.select_instance("b");
    });
    h.with_agent(move |_| assert_eq!(store.draft.get(), "Unrelated"));
    assert!(
        std::iter::from_fn(|| rx.try_recv().ok()).all(|i| matches!(i, Intent::FocusAgent { .. }))
    );
}
