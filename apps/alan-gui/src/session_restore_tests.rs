use super::*;
use crate::agent_bridge::tests::mock_live_instance;
use crate::model::Activity;
use std::path::PathBuf;

#[test]
fn snapshot_captures_managed_durable_and_excludes_ephemeral_and_external() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        (view(), store)
    });
    harness.with_agent(move |_| {
        let mut durable = mock_live_instance("boot-durable", "/agent/1", "/agent/1");
        durable.managed = true;
        durable.ephemeral = false;
        durable.project_dir = Some(PathBuf::from("/tmp/repo-durable"));
        durable.posture = "smart".into();
        durable.snap.history = Some(crate::session_snapshot::HistoryContinuity {
            session_scope: None,
            source_rollout_id: None,
            current_rollout_id: Some("rollout-001".into()),
            ephemeral: false,
            grant_ids: vec!["grant-a".into(), "grant-revoked".into()],
        });
        durable.snap.grants = vec!["/mnt/host/a · rw".into()];
        store.saved_grants.set(vec![
            crate::cli_bridge::SavedGrantDto {
                id: "grant-a".into(),
                label: "a".into(),
                namespace_path: "/mnt/host/a".into(),
                canonical_path: PathBuf::from("/tmp/a"),
                access: "rw".into(),
                revision: 1,
                revoked: false,
            },
            crate::cli_bridge::SavedGrantDto {
                id: "grant-revoked".into(),
                label: "revoked".into(),
                namespace_path: "/mnt/host/revoked".into(),
                canonical_path: PathBuf::from("/tmp/revoked"),
                access: "ro".into(),
                revision: 1,
                revoked: true,
            },
        ]);
        durable.snap.activity = Activity::Running;

        let mut ephemeral = mock_live_instance("boot-ephem", "/agent/2", "/agent/2");
        ephemeral.managed = true;
        ephemeral.ephemeral = true;
        ephemeral.project_dir = Some(PathBuf::from("/tmp/repo-ephem"));

        let mut external = mock_live_instance("boot-ext", "/agent/3", "/agent/3");
        external.managed = false;
        external.project_dir = Some(PathBuf::from("/tmp/repo-ext"));
        external.snap.history = Some(crate::session_snapshot::HistoryContinuity {
            session_scope: None,
            source_rollout_id: None,
            current_rollout_id: Some("rollout-ext".into()),
            ephemeral: false,
            grant_ids: Vec::new(),
        });

        store.instances.set(vec![durable, ephemeral, external]);
        store.focus.set(Some("boot-durable".into()));
    });
    harness.with_agent(move |_| {
        store.draft.set("unsent draft text".into());

        assert!(store.has_ephemeral_managed_host());
        assert!(
            store
                .stop_summary()
                .contains("Ephemeral sessions will be discarded")
        );

        let (snap, boot_map) = store.build_session_snapshot();
        assert!(!snap.clean_shutdown);
        assert_eq!(snap.slots.len(), 1);
        assert_eq!(
            boot_map.get("boot-durable").map(String::as_str),
            Some("slot-0")
        );
        let slot = &snap.slots[0];
        assert_eq!(slot.meta.project_dir, PathBuf::from("/tmp/repo-durable"));
        assert_eq!(slot.meta.rollout_id.as_deref(), Some("rollout-001"));
        assert_eq!(slot.meta.posture, "smart");
        assert_eq!(slot.meta.grant_ids, vec!["grant-a".to_string()]);
        assert!(slot.meta.was_running);
        assert!(!slot.meta.shutdown_verified);
        assert_eq!(slot.draft_text, "unsent draft text");

        // Switching focus to a child agent must not attribute the child's
        // unsent draft to the root rollout slot.
        store.instances.update(|list| {
            list[0].agent = Some("/agent/99".into());
        });
    });
    harness.with_agent(move |_| {
        store.draft.set("child-only draft".into());
        let (child_focused_snap, _) = store.build_session_snapshot();
        assert_eq!(child_focused_snap.slots[0].draft_text, "unsent draft text");

        // When `saved_grants` has not finished loading yet, known seeded grant IDs
        // for a restored boot are retained while unknown/auto-cwd IDs stay excluded.
        store.saved_grants.set(Vec::new());
        store.quit_snapshot_slots.with(|t| {
            t.seeded_grants
                .insert("boot-durable".into(), vec!["grant-a".into()]);
        });
        let (unloaded_grants_snap, _) = store.build_session_snapshot();
        assert_eq!(
            unloaded_grants_snap.slots[0].meta.grant_ids,
            vec!["grant-a".to_string()]
        );
    });
}

#[test]
fn dismiss_restore_slot_clears_slot_and_notice_lifecycle() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let slot = RestoreSlot {
            id: "slot-missing".into(),
            meta: RestoreSlotMeta {
                draft_only: false,
                view: None,
                project_key: None,
                project_dir: PathBuf::from("/nonexistent/alan-gui-restore-dir"),
                session_scope: None,
                rollout_id: Some("rollout-missing".into()),
                posture: "governed".into(),
                grant_ids: vec![],
                stage_tab: "conversation".into(),
                was_running: true,
                had_pending_requests: false,
                shutdown_verified: true,
            },
            draft_text: "keep me safe".into(),
        };
        store.restore_slots.update(|m| {
            m.insert(
                slot.id.clone(),
                RestoreSlotState {
                    slot,
                    status: RestoreSlotStatus::Failed {
                        message: "Project directory no longer exists".into(),
                        dir_exists: false,
                    },
                },
            );
        });
        store.open_tile(Target::RestoringSlot("slot-missing".into()), false);
        // Unresolved restore slots must be preserved across subsequent quits
        // until explicitly dismissed.
        let (snap_before_dismiss, _) = store.build_session_snapshot();
        assert_eq!(snap_before_dismiss.slots.len(), 1);
        assert_eq!(
            snap_before_dismiss.slots[0].meta.project_dir,
            PathBuf::from("/nonexistent/alan-gui-restore-dir")
        );
        assert_eq!(snap_before_dismiss.slots[0].draft_text, "keep me safe");

        // In-flight restores hold the shutdown barrier and prompt on Quit.
        store.restoring_inflight.set(1);
        assert!(store.shutdown_pending());
        store.request_quit();
        assert!(store.confirm_quit.get_untracked());
        store.cancel_shutdown();
        store.restoring_inflight.set(0);
        assert!(!store.shutdown_pending());

        store.copy_recovery_draft(snap_before_dismiss.slots[0].draft_text.clone());
        store.request_dismiss_slot("slot-missing", false);
        assert!(store.confirm_action.get_untracked().is_some());
        store.accept_confirm();
        assert!(store.restore_slots.with_untracked(|m| m.is_empty()));
        let (copied, _) = store.build_session_snapshot();
        assert_eq!(copied.slots.len(), 1);
        assert_eq!(copied.slots[0].draft_text, "keep me safe");
        let next = Store::new();
        assert!(next.begin_restore_snapshot(copied));
        assert_eq!(next.focus_view()["kind"], "blank");
        assert_eq!(next.copied_drafts(), ["keep me safe"]);

        store.restore_notices.update(|m| {
            m.insert("boot-1".into(), RestoreNotice::InterruptedWhileRunning);
        });
        store.dismiss_restore_notice("boot-1");
        assert!(store.restore_notices.with_untracked(|m| m.is_empty()));
    });
}

#[test]
fn restore_notice_reflects_unverified_interrupted_and_waiting_states() {
    let mut slot = RestoreSlot {
        id: "slot-0".into(),
        meta: RestoreSlotMeta {
            draft_only: false,
            view: None,
            project_key: None,
            project_dir: PathBuf::from("/tmp/repo"),
            session_scope: None,
            rollout_id: Some("r1".into()),
            posture: "governed".into(),
            grant_ids: vec![],
            stage_tab: "conversation".into(),
            was_running: false,
            had_pending_requests: false,
            shutdown_verified: true,
        },
        draft_text: String::new(),
    };
    assert_eq!(RestoreNotice::from_slot(&slot), None);

    slot.meta.had_pending_requests = true;
    assert_eq!(
        RestoreNotice::from_slot(&slot),
        Some(RestoreNotice::WaitingForInput)
    );

    slot.meta.was_running = true;
    assert_eq!(
        RestoreNotice::from_slot(&slot),
        Some(RestoreNotice::InterruptedWhileRunning)
    );

    slot.meta.shutdown_verified = false;
    assert_eq!(
        RestoreNotice::from_slot(&slot),
        Some(RestoreNotice::ShutdownUnverified)
    );
}

#[test]
fn default_reopen_is_false_and_keep_running_preserves_browser_and_workstation() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        assert!(!store.reopen_on_launch.get_untracked());

        // Seed a running managed instance so `request_quit` opens confirmation instead of exiting.
        let mut running = mock_live_instance("boot-active", "/agent/1", "/agent/1");
        running.managed = true;
        running.snap.activity = Activity::Running;
        store.instances.set(vec![running]);

        // Seed active Browser Takeover viewport + drafts and an in-flight Workstation operation.
        store.browser.update(|b| {
            b.open = true;
            b.instance_key = Some("boot-active".into());
        });
        store.browser_drafts.update(|d| {
            d.action_ref_draft = "e7".into();
        });
        let cancel_token = crate::workstation::WorkstationCancelToken::new();
        let token_check = cancel_token.clone();
        store.workstation_runtime.with(|rt| {
            rt.active_cancel = Some(cancel_token);
        });
        store.workstation.update(|w| {
            w.begin_operation(crate::workstation::WorkstationOperation::Boot);
        });

        // Request quit -> prompts confirmation; clicking Keep Running preserves Browser & VM op.
        store.request_quit();
        assert!(store.confirm_quit.get_untracked());
        assert!(store.browser.with_untracked(|b| b.open));
        assert_eq!(
            store
                .browser_drafts
                .with_untracked(|d| d.action_ref_draft.clone()),
            "e7"
        );
        assert!(store.workstation.with_untracked(|w| w.is_busy()));
        assert!(!token_check.is_cancelled());

        store.cancel_shutdown();
        assert!(!store.confirm_quit.get_untracked());
        assert!(store.browser.with_untracked(|b| b.open));
        assert!(store.workstation.with_untracked(|w| w.is_busy()));
        assert!(!token_check.is_cancelled());

        // Prevent `finish_shutdown()` from terminating the headless test process.
        store.stop_failures.set(vec!["test-hold".into()]);
        store.quit_now();
        assert!(store.quitting.get_untracked());
        assert!(!store.browser.with_untracked(|b| b.open));
        assert!(store.browser_drafts.with_untracked(|d| d.is_empty()));
        assert!(!store.workstation.with_untracked(|w| w.is_busy()));
        assert!(token_check.is_cancelled());
    });
}

#[cfg(unix)]
#[test]
fn drain_remote_proxies_tracks_stopping_until_child_exits() {
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let _guard = rt.enter();
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));

    let child = std::process::Command::new("/bin/sh")
        .args(["-c", "cat >/dev/null"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("spawn proxy fixture");
    let ready = crate::remote::parse_proxy_ready_line(
        r#"{"type":"remote_ready","peer_id":"peer-drain","device_label":"Drain Mac","lease_id":"lease-d","entry_pid":1,"transport_path":"direct","boot_id":"b00d0000-0000-4000-8000-000000000011","pid":9003,"runtime_dir":"/tmp/alanr-drain","socket":"/tmp/alanr-drain/namespace.ap.sock"}"#,
    )
    .expect("ready");
    let proxy = crate::remote::RemoteProxy::from_test_child(ready, child);

    harness.with_agent(move |_| {
        store.drain_remote_proxies(vec![proxy]);
        assert_eq!(store.stopping.get_untracked(), 1);
        assert!(store.shutdown_pending());
    });

    for _ in 0..80 {
        harness.flush_tasks();
        if harness.with_agent(move |_| store.stopping.get_untracked() == 0) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    harness.with_agent(move |_| {
        assert_eq!(store.stopping.get_untracked(), 0);
        assert!(!store.shutdown_pending());
    });
}

#[test]
fn only_a_matching_live_agent_replaces_its_card_and_recovers_unsent_text() {
    let (mut harness, (before, after)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let before = Store::new();
        let after = Store::new();
        crate::desktop::install(before);
        crate::desktop::install(after);
        (view(), (before, after))
    });
    harness.with_agent(move |_| {
        let mut live = mock_live_instance("same", "/agent/7", "/agent/1");
        live.candidate.runtime_dir = crate::discovery::canonical_runtime_dir().expect("runtime");
        live.project_dir = None;
        live.managed = false;
        live.snap.observed = Some(std::time::Instant::now());
        live.snap.processes.push(crate::model::ProcessNode {
            pid: 7,
            agent_path: "/agent/7".into(),
            parent_pid: Some(1),
            status: "running".into(),
            title: "Workspace".into(),
        });
        before.instances.set(vec![live]);
        let dir = std::env::temp_dir();
        let path = "/agent/7";
        before.scoped_workstreams.with(|s| {
            s.push(crate::state::ScopedWorkstream {
                project_grant_ref: None,
                boot: "same".into(),
                agent: path.into(),
                dir,
                posture: "governed".into(),
                project_key: None,
            })
        });
        before.open_tile(Target::Agent("same".into(), path.into()), false);
    });
    harness.with_agent(move |_| {
        let mut live = before.focused().unwrap();
        let agent = Target::Agent("same".into(), "/agent/7".into());
        before.draft.set("still unsent".into());
        before.show_diff();
        before.open_agents_monitor();
        before.close_monitor();
        let (mut snapshot, _) = before.build_session_snapshot();
        // Remember the actual automatic width (20% of this 1280 pt desk).
        assert_eq!(snapshot.layout.monitor, Some((256, true)));
        assert_eq!(snapshot.slots[0].draft_text, "still unsent");
        // Saved order: Agent, its Diff, Monitor, next workspace.
        snapshot.layout.monitor_index = Some(2);
        let mut other = snapshot.slots[0].clone();
        other.id = "next".into();
        let view = other.meta.view.as_mut().unwrap();
        view.position = 3;
        view.boot = "other".into();
        snapshot.slots.push(other);
        assert!(after.begin_restore_snapshot(snapshot));
        assert!(!after.desktop.monitor_open());
        let card = after.focus_view();
        assert_eq!(card["kind"], "restoring");
        let publish = |instance: &Instance| {
            after.instances.set(vec![instance.clone()]);
            after.apply_batch(vec![crate::worker::Update::Snapshot {
                key: instance.key().into(),
                epoch: instance.focus_epoch,
                snap: Box::new(instance.snap.clone()),
            }]);
        };
        live.candidate.status.boot_id = "restarted".into();
        publish(&live);
        assert_eq!(after.focus_view(), card);
        live.candidate.status.boot_id = "same".into();
        live.snap.processes[0].status = "exited".into();
        publish(&live);
        assert_eq!(after.focus_view(), card);
        live.snap.processes[0].status = "running".into();
        publish(&live);
        assert_eq!(after.focus_view()["kind"], "diff");
        assert!(after.desktop.contains(&agent));
        assert_eq!(after.session_layout().monitor_index, Some(2));
        after.dismiss_restore_slot("next");
    });
    harness.with_agent(move |_| {
        assert_eq!(after.draft.get_untracked(), "still unsent");
        after.draft.set("edited".into());
        after.reconnect_session_views("same");
        // A late Continue receipt must not deliver a draft already claimed by a live Agent.
        after.finish_continuation("slot-0", "same", "/agent/8");
        let (text, _) = after.draft_and_stage_for_agent("same", "/agent/8", false, "conversation");
        assert!(text.is_empty());
        let (saved, _) = after.build_session_snapshot();
        assert_eq!(saved.slots[0].draft_text, "edited");
        after.apply_batch(vec![crate::worker::Update::Lost {
            key: "same".into(),
            reason: "offline".into(),
        }]);
        let old = after.build_session_snapshot().0;
        assert_eq!(old.slots[0].draft_text, "edited");
        let mut next = old.clone();
        next.slots[0].draft_text = "new session".into();
        next.keep_unopened_drafts(old);
        assert_eq!(next.slots.len(), 2);
        assert_ne!(next.slots[0].id, next.slots[1].id);
        assert_eq!(next.slots[1].draft_text, "edited");
        after.instances.set(vec![]);
        assert!(after.build_session_snapshot().0.slots.is_empty());
    });
}
