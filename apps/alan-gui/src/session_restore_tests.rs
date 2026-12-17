use super::*;
use crate::agent_bridge::tests::mock_live_instance;
use crate::model::Activity;
use std::path::PathBuf;

#[test]
fn snapshot_captures_managed_durable_and_excludes_ephemeral_and_external() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let mut durable = mock_live_instance("boot-durable", "/agent/1", "/agent/1");
        durable.managed = true;
        durable.ephemeral = false;
        durable.project_dir = Some(PathBuf::from("/tmp/repo-durable"));
        durable.posture = "smart".into();
        durable.snap.history = Some(crate::session_snapshot::HistoryContinuity {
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
                revoked: false,
            },
            crate::cli_bridge::SavedGrantDto {
                id: "grant-revoked".into(),
                label: "revoked".into(),
                namespace_path: "/mnt/host/revoked".into(),
                canonical_path: PathBuf::from("/tmp/revoked"),
                access: "ro".into(),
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
            current_rollout_id: Some("rollout-ext".into()),
            ephemeral: false,
            grant_ids: Vec::new(),
        });

        store.instances.set(vec![durable, ephemeral, external]);
        store.focus.set(Some("boot-durable".into()));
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
        store.draft.set("child-only draft".into());
        let (child_focused_snap, _) = store.build_session_snapshot();
        assert!(child_focused_snap.slots[0].draft_text.is_empty());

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
                project_key: None,
                project_dir: PathBuf::from("/nonexistent/alan-gui-restore-dir"),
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

        store.dismiss_restore_slot("slot-missing");
        assert!(store.restore_slots.with_untracked(|m| m.is_empty()));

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
            project_key: None,
            project_dir: PathBuf::from("/tmp/repo"),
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
