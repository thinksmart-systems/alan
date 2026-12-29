use super::attention::press_id;
use super::*;
use alan_agent_protocol::continuity::Observation;
use serde_json::json;

fn origin() -> Target {
    Target::Agent("boot".into(), "/agent/2".into())
}

#[test]
fn verify_opens_the_peers_own_sources_and_tracks_resolution() {
    fn observation(unresolved: u64, outcome: &str) -> Observation {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        // The last action has completed. Its receipt does not describe the earlier operation.
        let data = json!({
            "version":1, "observed_at":now, "last_action":12, "last_tool":"read_file",
            "completed":1,"failed":0,"unresolved":unresolved,"uncertain":unresolved,
            "pending":[],"has_work":false,
            "runtime":{"boot_id":"boot","pid":4,"backend":"local","recovered":false,
                "effects":{"revision":if outcome == "unknown" { 1 } else { 2 },"count":1,
                    "operations":[{"id":"ef-00000000-0000-4000-8000-000000000001","outcome":outcome}]}}
        });
        Observation::parse(data.to_string().as_bytes(), "boot", "/agent/4").unwrap()
    }

    for (source, suffix) in [
        ("actions", "actions"),
        ("queue", "machine/ui/queue"),
        ("continuity", "machine/ui/continuity"),
    ] {
        let (mut h, (store, panel, mut intents)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            let mut i =
                crate::agent_bridge::tests::mock_live_instance("boot", "/agent/2", "/agent/2");
            i.snap.root_known = true;
            i.snap.census_listed = true;
            i.snap.census_complete = true;
            i.snap.requests_complete = true;
            i.snap.observed = Some(Instant::now());
            i.snap.peers_observed = i.snap.observed;
            for pid in [2, 4] {
                i.snap.processes.push(crate::model::ProcessNode {
                    pid,
                    agent_path: format!("/agent/{pid}"),
                    parent_pid: None,
                    status: "live".into(),
                    title: format!("Session {pid}"),
                });
            }
            i.snap.peers.push(crate::client::Peer {
                path: "/agent/4".into(),
                activity: crate::model::Activity::Idle,
                requests_complete: true,
                continuity: Some(observation(1, "unknown")),
                ..Default::default()
            });
            store.instances.set(vec![i]);
            store.focus.set(Some("boot".into()));
            store.open_tile(origin(), false);
            store.desktop.owner.set(origin());
            store.draft.set("keep writing".into());
            store.projects.set(vec![serde_json::from_value(json!({
                "project_key":"Beta","canonical_root_path":"/projects/Beta","unread_inbox_count":0
            })).unwrap()]);
            store.scoped_workstreams.with(|scopes| {
                scopes.push(crate::state::ScopedWorkstream {
                    project_grant_ref: None,
                    boot: "boot".into(),
                    agent: "/agent/4".into(),
                    dir: "/projects/Beta".into(),
                    posture: "governed".into(),
                    project_key: Some("Beta".into()),
                })
            });
            store.selected_project.set(Some("Beta".into()));
            store.open_agents_monitor();
            let panel = element_ref();
            (
                show_monitor(store).element_ref(&panel),
                (store, panel, store.record_intents()),
            )
        });
        h.core_mut().host_event("inspect", &serde_json::Value::Null);
        let summary = press_id(&mut h, "alan.monitor.project");
        assert!(summary.contains("Verify 1"), "{summary}");
        press_id(&mut h, &format!("alan.monitor.project.evidence.4.{source}"));
        let crate::worker::Intent::Namespace { key, path, .. } = intents.try_recv().unwrap() else {
            panic!("expected a read of {source}");
        };
        assert_eq!(key, "boot");
        assert_eq!(path, format!("/agent/4/{suffix}"));
        h.with_agent(move |_| {
            assert_eq!(store.active_target(), Some(Target::Namespace(key.clone())));
            assert_eq!(
                store.desktop.pages.with(|pages| pages[&key].path.clone()),
                path
            );
            store
                .instances
                .update(|list| list[0].snap.peers[0].continuity = Some(observation(0, "unknown")));
        });
        let unknown = panel_text(&mut h, panel);
        assert!(unknown.contains("Verify 1"), "{unknown}");
        h.with_agent(move |_| {
            store
                .instances
                .update(|list| list[0].snap.peers[0].continuity = Some(observation(0, "applied")));
        });
        let resolved = panel_text(&mut h, panel);
        assert!(resolved.contains("Verify 0"), "{resolved}");
        assert!(!resolved.contains("Verify · /agent/4"), "{resolved}");
        h.with_agent(move |_| {
            assert!(store.exit_monitor());
            assert_eq!(store.active_target(), Some(origin()));
            assert_eq!(store.draft.get(), "keep writing");
        });
        assert!(intents.try_recv().is_err());
    }
}
