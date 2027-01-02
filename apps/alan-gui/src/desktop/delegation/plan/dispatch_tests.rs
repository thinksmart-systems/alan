//! P9.3 least-privilege Root autonomous dispatch, live reuse, progress
//! inspection, stale-review invalidation, and LegacyRulesOnly rollback tests.

use std::path::Path;

use nsh_ui_sdk::AgentCoreHarness;

use crate::{
    cli_bridge::{ProjectRecordDto, SavedGrantDto},
    desktop::delegation::{
        dispatch,
        plan::{PlanAccess, PlanningMode},
        route,
    },
    model::{Activity, ProcessNode},
    state::Store,
    work::{Choice, Destination, ProjectRoot},
    worker::Intent,
};

fn project_dto(key: &str, dir: &Path, grant_ref: Option<&str>) -> ProjectRecordDto {
    serde_json::from_value(serde_json::json!({
        "project_key": key,
        "canonical_root_path": dir,
        "grant_ref": grant_ref,
    }))
    .unwrap()
}

fn saved_grant_dto(
    id: &str,
    dir: &Path,
    access: &str,
    revision: u64,
    revoked: bool,
) -> SavedGrantDto {
    SavedGrantDto {
        id: id.into(),
        label: id.into(),
        namespace_path: format!("/mnt/grants/{id}"),
        canonical_path: dir.to_path_buf(),
        access: access.into(),
        revision,
        revoked,
    }
}

fn mount_root_store(boot: &str) -> (AgentCoreHarness, Store) {
    let boot = boot.to_owned();
    AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        dispatch::test_root(store, &boot);
        store.desktop.board.update(|board| {
            board.viewport = 1200.;
            board.open(store.desktop.owner.get(), false);
        });
        (
            crate::overlay(
                store,
                move || store.desktop.delegation.get(),
                crate::desktop::delegation::render,
            ),
            store,
        )
    })
}

#[test]
fn autonomous_dispatch_uses_saved_grants_narrows_read_only_and_refuses_escalation() {
    let boot = crate::client::fresh_uuid_v4();
    let dir = tempfile::tempdir().unwrap();
    let alpha_dir = dir.path().canonicalize().unwrap().join("alpha");
    let docs_dir = dir.path().canonicalize().unwrap().join("docs");
    std::fs::create_dir_all(&alpha_dir).unwrap();
    std::fs::create_dir_all(&docs_dir).unwrap();

    let (mut h, store) = mount_root_store(&boot);
    h.with_agent(move |_| {
        let mut intents = store.record_intents();
        let owner = store.desktop.owner.get();
        store.projects.set(vec![
            project_dto("alpha", &alpha_dir, Some("grant-alpha-rw")),
            project_dto("docs", &docs_dir, Some("grant-docs-ro")),
        ]);
        store.saved_grants.set(vec![
            saved_grant_dto("grant-alpha-rw", &alpha_dir, "read_write", 2, false),
            saved_grant_dto("grant-docs-ro", &docs_dir, "read_only", 1, false),
        ]);

        // 1. RW saved grant narrowed to read-only for an audit task (no modal, no focus switch).
        store
            .draft
            .set("Read-only audit of license headers in alpha.".into());
        crate::canvas::submit_composer_or_slash(store, false);
        assert!(!store.desktop.delegation.get());
        assert!(store.draft.get().is_empty());
        assert_eq!(store.desktop.owner.get(), owner);
        let Intent::StartProject(ro_req) = intents.try_recv().unwrap() else {
            panic!("expected StartProject for narrowed RO dispatch");
        };
        assert_eq!(ro_req.project_key, "alpha");
        assert_eq!(ro_req.access.as_deref(), Some("read_only"));
        assert_eq!(ro_req.saved_grant_id.as_deref(), Some("grant-alpha-rw"));
        assert_eq!(ro_req.saved_grant_revision, Some(2));
        assert!(intents.try_recv().is_err());

        // 2. RW saved grant covers a write task directly.
        store
            .draft
            .set("Fix the failing parser test in alpha.".into());
        crate::canvas::submit_composer_or_slash(store, false);
        assert!(!store.desktop.delegation.get());
        assert!(store.draft.get().is_empty());
        let Intent::StartProject(rw_req) = intents.try_recv().unwrap() else {
            panic!("expected StartProject for RW dispatch");
        };
        assert_eq!(rw_req.project_key, "alpha");
        assert_eq!(rw_req.access.as_deref(), Some("read_write"));
        assert_eq!(rw_req.saved_grant_id.as_deref(), Some("grant-alpha-rw"));
        assert_eq!(rw_req.saved_grant_revision, Some(2));

        // 3. RO saved grant covers a read-only task.
        store.draft.set("Summarize README in docs.".into());
        crate::canvas::submit_composer_or_slash(store, false);
        assert!(!store.desktop.delegation.get());
        let Intent::StartProject(docs_ro) = intents.try_recv().unwrap() else {
            panic!("expected StartProject for docs RO");
        };
        assert_eq!(docs_ro.project_key, "docs");
        assert_eq!(docs_ro.access.as_deref(), Some("read_only"));
        assert_eq!(docs_ro.saved_grant_id.as_deref(), Some("grant-docs-ro"));
        assert_eq!(docs_ro.saved_grant_revision, Some(1));

        // 4. RO saved grant refuses write escalation fail-closed and keeps draft.
        let write_docs = "Edit README in docs and add release notes.";
        store.draft.set(write_docs.into());
        crate::canvas::submit_composer_or_slash(store, false);
        assert!(!store.desktop.delegation.get());
        assert_eq!(store.draft.get(), write_docs);
        assert!(intents.try_recv().is_err());
        assert!(store.toast.get().unwrap().0.contains("read-only"));

        // 5. Revoked grant fails closed and keeps draft.
        store.saved_grants.update(|gs| gs[0].revoked = true);
        let after_revoke = "Audit Cargo.toml in alpha.";
        store.draft.set(after_revoke.into());
        crate::canvas::submit_composer_or_slash(store, false);
        assert!(!store.desktop.delegation.get());
        assert_eq!(store.draft.get(), after_revoke);
        assert!(intents.try_recv().is_err());
        assert!(store.toast.get().unwrap().0.contains("revoked"));
    });
}

#[test]
fn fresh_project_confirmation_respects_requested_access_and_invalidates_on_change() {
    let boot = crate::client::fresh_uuid_v4();
    let dir = tempfile::tempdir().unwrap();
    let fresh_dir = dir.path().canonicalize().unwrap().join("fresh");
    let collision_dir = dir.path().canonicalize().unwrap().join("x").join("fresh");
    std::fs::create_dir_all(&fresh_dir).unwrap();
    std::fs::create_dir_all(&collision_dir).unwrap();

    let (mut h, store) = mount_root_store(&boot);
    let mut intents = h.with_agent(move |_| {
        store
            .projects
            .set(vec![project_dto("fresh", &fresh_dir, None)]);
        store.record_intents()
    });

    // Open planned confirmation in Root for an unaddressed RO goal on a project without a saved grant.
    h.with_agent(move |_| {
        let goal = "Check Cargo.lock versions in fresh.";
        store.draft.set(goal.into());
        crate::canvas::submit_composer_or_slash(store, false);
        assert!(store.desktop.delegation.get());
        let req = store.desktop.dispatch.get().unwrap();
        assert_eq!(req.project_key, "fresh");
        assert_eq!(req.access.as_deref(), Some(PlanAccess::ReadOnly.as_str()));
        assert!(req.saved_grant_id.is_none());
        assert!(store.desktop.route.get().unwrap().current(store));
    });

    // Introduce a same-name project collision before confirmation -> review becomes stale.
    h.with_agent(move |_| {
        store.projects.update(|ps| {
            ps.push(project_dto("x/fresh", &collision_dir, None));
        });
        assert!(!store.desktop.route.get().unwrap().current(store));
    });
    h.core_mut().remount();
    crate::desktop::product_gate::attention::press_id(&mut h, "alan.root.confirm");
    assert!(intents.try_recv().is_err());

    // Remove the collision, reopen, and confirm -> emits StartProject with read_only access.
    h.with_agent(move |_| {
        store.close_delegation();
        store.projects.update(|ps| ps.truncate(1));
        crate::canvas::submit_composer_or_slash(store, false);
        assert!(store.desktop.delegation.get());
    });
    h.core_mut().remount();
    crate::desktop::product_gate::attention::press_id(&mut h, "alan.root.confirm");
    let Intent::StartProject(confirmed) = intents.try_recv().unwrap() else {
        panic!("expected confirmed StartProject");
    };
    assert_eq!(confirmed.project_key, "fresh");
    assert_eq!(confirmed.access.as_deref(), Some("read_only"));
    assert!(confirmed.saved_grant_id.is_none());
    h.with_agent(move |_| assert!(store.draft.get().is_empty()));
}

#[test]
fn progress_inspection_live_reuse_checkpoint_resume_and_stale_owner_refusal() {
    let boot = crate::client::fresh_uuid_v4();
    let (mut h, store) = mount_root_store(&boot);
    let boot_clone = boot.clone();
    let mut intents = h.with_agent(move |_| {
        let root = ProjectRoot {
            boot_id: boot_clone.clone(),
            project_key: "paper".into(),
            root_pid: 8,
            root_rollout_id: None,
        };
        store.instances.update(|list| {
            let inst = &mut list[0];
            inst.snap.project_root = Some(root.clone());
            inst.snap.processes.push(ProcessNode {
                pid: 19,
                agent_path: "/agent/19".into(),
                parent_pid: Some(8),
                title: "audit-live".into(),
                status: "running".into(),
            });
            inst.snap.peers.push(crate::client::Peer {
                path: "/agent/19".into(),
                activity: Activity::Running,
                ..Default::default()
            });
            inst.snap.work.push(Choice {
                origin: None,
                persistent: Some(true),
                root: root.clone(),
                name: "audit-live".into(),
                title: "Live Audit".into(),
                destination: Destination::Focus {
                    path: "/agent/19".into(),
                    run: "run-19".into(),
                },
            });
            inst.snap.work.push(Choice {
                origin: None,
                persistent: Some(true),
                root,
                name: "docs-cp".into(),
                title: "Docs Checkpoint".into(),
                destination: Destination::Resume("c".repeat(64)),
            });
        });
        store.record_intents()
    });

    // 1. Progress inspection stays read-only with zero intents and zero focus changes.
    h.with_agent(move |_| {
        let owner = store.desktop.owner.get();
        store
            .draft
            .set("How is the audit-live workstream going?".into());
        crate::canvas::submit_composer_or_slash(store, false);
        assert_eq!(store.desktop.owner.get(), owner);
        assert!(!store.desktop.monitor_open());
        assert!(store.draft.get().is_empty());
        let notice = store.toast.get().unwrap().0;
        assert!(
            notice.contains("audit-live")
                && notice.contains("running")
                && notice.contains("/agent/19"),
            "{notice}"
        );
    });
    assert!(intents.try_recv().is_err());

    // 2. Live Workstream reuse submits directly to the active owner without switching focus.
    h.with_agent(move |_| {
        let owner = store.desktop.owner.get();
        store
            .draft
            .set("Continue audit-live workstream, also inspect Cargo.lock.".into());
        crate::canvas::submit_composer_or_slash(store, false);
        assert_eq!(store.desktop.owner.get(), owner);
        assert!(!store.desktop.delegation.get());
        assert!(store.draft.get().is_empty());
    });
    let Intent::SubmitScoped {
        key,
        agent,
        body,
        steer,
        mounts,
        ..
    } = intents.try_recv().unwrap()
    else {
        panic!("expected SubmitScoped for live workstream reuse");
    };
    assert_eq!(key, boot);
    assert_eq!(agent, "/agent/19");
    assert!(!steer);
    assert!(mounts.is_empty());
    assert!(body.contains("Cargo.lock"));

    // 3. Stale live owner refuses delivery without substituting another owner.
    h.with_agent(move |_| {
        store.instances.update(|list| {
            list[0]
                .snap
                .processes
                .iter_mut()
                .find(|p| p.pid == 19)
                .unwrap()
                .status = "exited".into();
        });
        let follow = "Continue audit-live workstream, check README.";
        store.draft.set(follow.into());
        crate::canvas::submit_composer_or_slash(store, false);
        assert_eq!(store.draft.get(), follow);
        assert!(store.toast.get().unwrap().0.contains("no longer live"));
    });
    assert!(intents.try_recv().is_err());

    // 4. Checkpoint resume opens exact review and dispatches Intent::Resume on confirmation.
    h.with_agent(move |_| {
        store
            .draft
            .set("Resume docs-cp workstream to finish reviewing logs.".into());
        crate::canvas::submit_composer_or_slash(store, false);
        assert!(store.desktop.delegation.get());
        assert!(store.desktop.resuming.get().is_some());
    });
    h.core_mut().remount();
    crate::desktop::product_gate::attention::press_id(&mut h, "alan.root.resume.confirm");
    let Intent::Resume { request, .. } = intents.try_recv().unwrap() else {
        panic!("expected Intent::Resume");
    };
    assert_eq!(request.stream_name, "docs-cp");
    assert_eq!(request.checkpoint_sha256, "c".repeat(64));
}

#[test]
fn multi_goal_hold_attachments_overrides_and_legacy_rollback() {
    let boot = crate::client::fresh_uuid_v4();
    let dir = tempfile::tempdir().unwrap();
    let alpha_dir = dir.path().canonicalize().unwrap().join("alpha");
    let beta_dir = dir.path().canonicalize().unwrap().join("beta");
    std::fs::create_dir_all(&alpha_dir).unwrap();
    std::fs::create_dir_all(&beta_dir).unwrap();

    let (mut h, store) = mount_root_store(&boot);
    h.with_agent(move |_| {
        let mut intents = store.record_intents();
        store.projects.set(vec![
            project_dto("alpha", &alpha_dir, Some("grant-alpha")),
            project_dto("beta", &beta_dir, Some("grant-beta")),
        ]);
        store.saved_grants.set(vec![
            saved_grant_dto("grant-alpha", &alpha_dir, "read_write", 1, false),
            saved_grant_dto("grant-beta", &beta_dir, "read_write", 1, false),
        ]);

        // 1. Multi-goal held in P9 with draft intact.
        let multi = "Check logs in alpha and check tests in beta.";
        store.draft.set(multi.into());
        crate::canvas::submit_composer_or_slash(store, false);
        assert_eq!(store.draft.get(), multi);
        assert!(intents.try_recv().is_err());
        assert!(store.toast.get().unwrap().0.contains("one goal"));

        // 2. Attachments hold autonomous dispatch.
        store
            .mount_chips
            .set(vec![crate::model::MountChip::new("/tmp/x".into(), false)]);
        let single = "Audit license headers in alpha.";
        store.draft.set(single.into());
        crate::canvas::submit_composer_or_slash(store, false);
        assert_eq!(store.draft.get(), single);
        assert!(intents.try_recv().is_err());
        store.mount_chips.set(Vec::new());

        // 3. Explicit : override bypasses planning.
        store.draft.set(":Audit license headers in alpha.".into());
        crate::canvas::submit_composer_or_slash(store, false);
        let Intent::Submit { body, .. } = intents.try_recv().unwrap() else {
            panic!("expected normal Root submit for : override");
        };
        assert_eq!(body, ":Audit license headers in alpha.");

        // 4. LegacyRulesOnly rollback restores P8 behavior without dropping shadow log or receipts.
        store
            .desktop
            .planning_mode
            .set(PlanningMode::LegacyRulesOnly);
        store.draft.set(single.into());
        crate::canvas::submit_composer_or_slash(store, false);
        let Intent::Submit { body, .. } = intents.try_recv().unwrap() else {
            panic!("expected Root submit under LegacyRulesOnly rollback");
        };
        assert_eq!(body, single);
        assert!(!store.desktop.shadow_plans.with(|q| q.is_empty()));
        assert!(!route::suggest(store, single));
    });
}

#[test]
fn read_only_saved_grant_blocks_write_escalation_without_opening_stale_overlay() {
    let boot = crate::client::fresh_uuid_v4();
    let dir = tempfile::tempdir().unwrap();
    let cedar_dir = dir.path().canonicalize().unwrap().join("cedar");
    std::fs::create_dir_all(&cedar_dir).unwrap();

    let (mut h, store) = mount_root_store(&boot);
    h.with_agent(move |_| {
        let mut intents = store.record_intents();
        store.projects.set(vec![project_dto(
            "cedar",
            &cedar_dir,
            Some("grant-cedar-ro"),
        )]);
        store.saved_grants.set(vec![saved_grant_dto(
            "grant-cedar-ro",
            &cedar_dir,
            "read_only",
            1,
            false,
        )]);

        let write_goal = "Fix the broken import in cedar.";
        store.draft.set(write_goal.into());
        crate::canvas::submit_composer_or_slash(store, false);

        assert_eq!(store.draft.get(), write_goal);
        assert!(intents.try_recv().is_err());
        assert!(!store.desktop.delegation.get());
        assert!(store.desktop.route.get().is_none());
        let (toast, ok) = store.toast.get().unwrap();
        assert!(!ok);
        assert!(
            toast.contains("read-only"),
            "expected read-only escalation guidance toast, got: {toast}"
        );
    });
}
