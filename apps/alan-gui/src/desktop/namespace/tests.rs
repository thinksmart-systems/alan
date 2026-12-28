use super::*;
#[test]
fn namespace_maps_only_observed_agent_directories_within_the_same_boot() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let mut i = crate::agent_bridge::tests::mock_live_instance("a", "/agent/8", "/agent/8");
        i.snap.processes = vec![crate::model::ProcessNode {
            pid: 8,
            agent_path: "/agent/8".into(),
            status: "running".into(),
            title: "Root".into(),
            parent_pid: None,
        }];
        store.instances.set(vec![i]);
        assert_eq!(
            store.live_agent("a", "/agent/root").as_deref(),
            Some("/agent/8")
        );
        assert!(store.live_agent("b", "/agent/8").is_none());
        assert!(store.live_agent("a", "/agent/8/machine").is_none());
        store
            .instances
            .update(|v| v[0].snap.processes[0].status = "exited".into());
        assert!(store.live_agent("a", "/agent/8").is_none());
    });
}
#[test]
fn history_focus_matches_one_fresh_root_even_with_duplicate_pids() {
    use crate::agent_bridge::tests::mock_live_instance;
    use nsh_ui_sdk::AgentCoreHarness;
    let live = |boot: &str, project: &str, id: &str| {
        let mut i = mock_live_instance(boot, "/agent/8", "/agent/8");
        i.snap.observed = Some(std::time::Instant::now());
        i.snap.project_root = Some(crate::work::ProjectRoot {
            boot_id: boot.into(),
            project_key: project.into(),
            root_pid: 8,
            root_rollout_id: Some(id.into()),
        });
        i.snap.processes.push(crate::model::ProcessNode {
            pid: 8,
            agent_path: "/agent/8".into(),
            status: "running".into(),
            title: "Root".into(),
            parent_pid: None,
        });
        i
    };
    let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.instances.set(vec![
            live("a", "p", "first"),
            live("b", "p", "second"),
            live("c", "other", "second"),
        ]);
        assert_eq!(
            owner(store, "a", "second"),
            Some(("b".into(), "/agent/8".into()))
        );
        store.instances.update(|v| v.push(live("d", "p", "second")));
        assert!(owner(store, "a", "second").is_none());
        store.instances.update(|v| {
            v.pop();
            v[1].snap.observed = None;
        });
        assert!(owner(store, "a", "second").is_none());
    });
}

#[test]
fn history_filters_and_refuses_other_projects_or_current_rollout() {
    let mut c = Catalog {
        active_project_fingerprint: Some("bound-a".into()),
        entries: vec![Entry {
            goal_snippet: "Fix Tape".into(),
            project_label: Some("My Alan".into()),
            updated_at: "2026-12-08".into(),
            rollout_id: "old".into(),
            project_fingerprint: Some("bound-a".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(c.entries[0].matches("alan tape 12-08 OLD"));
    assert!(!c.entries[0].matches("other tape"));
    assert!(c.entries[0].summary().contains("My Alan"));
    c.entries[0].project_label = Some("Alan\nOther".into());
    assert!(!c.entries[0].summary().contains("Alan"));
    assert!(!c.entries[0].matches("Other"));
    c.entries[0].project_label = None;
    assert!(c.entries[0].matches("tape 12-08 OLD"));
    assert!(!c.entries[0].matches("alan"));
    assert!(!c.resumable("old"));
    c.entries[0].live = Some(true);
    assert!(c.entries[0].summary().contains("Live elsewhere"));
    assert!(!c.resumable("old"));
    c.entries[0].live = Some(false);
    assert!(c.resumable("old"));
    let legacy: Catalog = serde_json::from_str(r#"{"entries":[]}"#).unwrap();
    assert_eq!(legacy.coverage, HistoryCoverage::Unknown);
    c.coverage = HistoryCoverage::Unavailable;
    assert!(!c.resumable("old"));
    c.coverage = HistoryCoverage::Partial;
    assert!(c.title().contains("Partial results"));
    assert!(c.resumable("old"));
    assert!(!c.resumable("unknown"));
    c.current_rollout_id = Some("old".into());
    assert!(!c.resumable("old"));
    c.current_rollout_id = None;
    c.active_project_fingerprint = Some("bound-b".into());
    assert!(!c.resumable("old"));
}
