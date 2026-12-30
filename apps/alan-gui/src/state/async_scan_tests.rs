use super::*;
use nsh_ui_sdk::AgentCoreHarness;
use std::sync::{Arc, Barrier};

fn fake_candidate(boot_id: &str) -> Candidate {
    Candidate {
        runtime_dir: PathBuf::from(format!("/tmp/alan-{boot_id}")),
        status: crate::discovery::HostStatus {
            version: 1,
            local_attachment_protocol_version: 4,
            boot_id: boot_id.into(),
            pid: 4242,
            owner_kind: "cli".into(),
            readiness: "ready".into(),
            socket: PathBuf::from("namespace.ap.sock"),
        },
    }
}

#[test]
fn late_host_attach_preserves_focus_and_reuses_the_same_connection() {
    let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.attach_live_host(false, || Err(crate::discovery::Rejection::Missing));
        assert!(store.instances.with_untracked(Vec::is_empty));
        store.attach(fake_candidate("active"));
        store.open_tile(crate::desktop::Target::Namespace("active".into()), false);
        store.draft.set("unsent".into());
        let original = store.desktop.active_id().unwrap();
        let (mut bridge, mut intents) = Bridge::recording();
        bridge.inspect_canonical = || {
            let mut candidate = fake_candidate("late");
            candidate.runtime_dir = crate::discovery::canonical_runtime_dir().unwrap();
            Ok(candidate)
        };
        store.bridge.replace(Some(bridge));
        store.open_agents_monitor();
        assert!(matches!(intents.try_recv(), Ok(Intent::Attach { .. })));
        store.open_agents_monitor();
        assert!(intents.try_recv().is_err());
        assert!(store.desktop.monitor_open());
        store.close_monitor();
        assert!(!store.desktop.monitor_open());
        assert_eq!(store.desktop.active_id(), Some(original));
        assert_eq!(store.draft.get_untracked(), "unsent");
        store.attach_live_host(false, || panic!("already attached"));
        assert_eq!(store.focus.get_untracked().as_deref(), Some("active"));
        assert_eq!(store.canonical_instance().unwrap().key(), "late");
        assert!(!store.owns_canonical_host());
    });
}

#[test]
fn async_scan_updates_candidates_and_discards_stale_generations() {
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let _guard = rt.enter();
    let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    let release_stale = Arc::new(Barrier::new(2));
    let stale_barrier = Arc::clone(&release_stale);

    harness.with_agent(move |_| {
        // Start a slow scan (generation 1) that blocks on a barrier.
        store.scan_with_discover(false, move || {
            stale_barrier.wait();
            vec![fake_candidate("stale-boot")]
        });
        // Non-blocking: candidates are still empty immediately after scan starts.
        assert!(store.candidates.get_untracked().is_empty());

        // Start a newer scan (generation 2) that completes immediately.
        store.scan_with_discover(true, || vec![fake_candidate("fresh-boot")]);
    });

    // Wait for generation 2 to land on the engine thread.
    for _ in 0..50 {
        harness.flush_tasks();
        let ready = harness.with_agent(move |_| {
            store
                .candidates
                .with_untracked(|c| c.iter().any(|x| x.status.boot_id == "fresh-boot"))
        });
        if ready {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    harness.with_agent(move |_| {
        let ids: Vec<String> = store
            .candidates
            .with_untracked(|c| c.iter().map(|x| x.status.boot_id.clone()).collect());
        assert_eq!(ids, vec!["fresh-boot"]);
        assert_eq!(
            store.toast.get_untracked(),
            Some(("1 running alan available".into(), true))
        );
    });

    // Now release generation 1 and verify it does NOT overwrite generation 2.
    release_stale.wait();
    std::thread::sleep(std::time::Duration::from_millis(30));
    harness.flush_tasks();
    harness.with_agent(move |_| {
        let ids: Vec<String> = store
            .candidates
            .with_untracked(|c| c.iter().map(|x| x.status.boot_id.clone()).collect());
        assert_eq!(ids, vec!["fresh-boot"]);
    });
}

#[test]
fn composer_typing_guard_expires_after_one_second() {
    let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        assert!(!store.composer_typing_guarded());
        store.mark_composer_typing();
        assert!(store.composer_typing_guarded());
        store.set_composer_typing_instant(
            std::time::Instant::now().checked_sub(std::time::Duration::from_millis(1_100)),
        );
        assert!(!store.composer_typing_guarded());
    });
}
