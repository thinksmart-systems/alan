use std::sync::Arc;

use alan_ap::{Fid, FileKind, FileServer, InProcessTransport, reference::MemFs};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::*;
use crate::file_backed::app::action_modal::ModalMode;
use crate::file_backed::app::{FileBackedAction, FileBackedEvent};
use crate::file_backed::{
    ProjectAccess, ProjectControl, ProjectControlResult, ProjectMountReceipt, project_io,
};

#[tokio::test]
async fn collect_diagnostics_separates_active_jit_leases_over_ap() {
    let fs = Arc::new(MemFs::writable());
    let nodes = [
        (Fid::ROOT, Fid::new(10), "mnt", FileKind::Dir),
        (Fid::new(10), Fid::new(11), "host-mount", FileKind::Dir),
        (Fid::new(11), Fid::new(12), "grants", FileKind::Dir),
        (Fid::new(12), Fid::new(13), "hm-1", FileKind::Dir),
        (Fid::new(13), Fid::new(14), "record", FileKind::File),
        (Fid::new(12), Fid::new(15), "hm-2", FileKind::Dir),
        (Fid::new(15), Fid::new(16), "record", FileKind::File),
        (Fid::new(12), Fid::new(17), "hm-3", FileKind::Dir),
        (Fid::new(17), Fid::new(18), "record", FileKind::File),
    ];
    for (parent, fid, name, kind) in nodes {
        fs.create(parent, fid, name, kind).await.unwrap();
    }
    for (_, fid, _, _) in nodes {
        fs.clunk(fid).await.unwrap();
    }
    let shell = alan_shell::Shell::new(InProcessTransport::new(fs));

    shell
        .write(
            "/mnt/host-mount/grants/hm-1/record",
            &serde_json::to_vec(&serde_json::json!({
                "id": "hm-1",
                "label": "alpha",
                "namespace_path": "/mnt/workstation/Developer/alpha",
                "access": "read_only",
                "provenance": JIT_RO_LEASE_PROVENANCE,
                "active": true,
                "owner_pid": 7
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    shell
        .write(
            "/mnt/host-mount/grants/hm-2/record",
            &serde_json::to_vec(&serde_json::json!({
                "id": "hm-2",
                "label": "beta",
                "namespace_path": "/mnt/workstation/Developer/beta",
                "access": "read_only",
                "provenance": JIT_RO_LEASE_PROVENANCE,
                "active": false,
                "owner_pid": 7
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    shell
        .write(
            "/mnt/host-mount/grants/hm-3/record",
            &serde_json::to_vec(&serde_json::json!({
                "id": "hm-3",
                "label": "work",
                "namespace_path": "/mnt/work",
                "access": "read_write",
                "provenance": "local-user",
                "active": true
            }))
            .unwrap(),
        )
        .await
        .unwrap();

    let diag = collect_diagnostics(&shell, "/agent/1").await;
    assert_eq!(diag.jit_leases.len(), 1);
    assert_eq!(diag.jit_leases[0].id, "hm-1");
    assert_eq!(
        diag.jit_leases[0].namespace_path,
        "/mnt/workstation/Developer/alpha"
    );
    assert_eq!(diag.jit_leases[0].owner_pid, Some(7));
    assert!(
        diag.host_grants
            .iter()
            .any(|g| g.contains("/mnt/work (read_write, active)"))
    );
    assert!(
        diag.host_grants
            .iter()
            .any(|g| g.contains("/mnt/workstation/Developer/beta (read_only, revoked)"))
    );
}

#[test]
fn status_modal_displays_and_revokes_selected_jit_lease_without_clearing_project() {
    let mut app = FileBackedApp::new("/agent/1".into());
    app.project = Some(ProjectMountReceipt {
        grant_id: "proj-1".into(),
        label: "work".into(),
        namespace_path: "/mnt/work".into(),
        access: ProjectAccess::ReadWrite,
    });
    app.modal.active = true;
    app.switch_modal_mode(ModalMode::Status);
    let generation = app.modal.generation;
    app.dispatch(FileBackedEvent::StatusPanelLoaded {
        generation,
        diagnostics: StatusDiagnostics {
            loaded: true,
            jit_leases: vec![
                HostGrantEntry {
                    id: "hm-10".into(),
                    label: "alpha".into(),
                    namespace_path: "/mnt/workstation/Developer/alpha".into(),
                    access: "read_only".into(),
                    provenance: JIT_RO_LEASE_PROVENANCE.into(),
                    active: true,
                    owner_pid: Some(4),
                },
                HostGrantEntry {
                    id: "hm-11".into(),
                    label: "beta".into(),
                    namespace_path: "/mnt/workstation/Developer/beta".into(),
                    access: "read_only".into(),
                    provenance: JIT_RO_LEASE_PROVENANCE.into(),
                    active: true,
                    owner_pid: Some(5),
                },
            ],
            ..StatusDiagnostics::default()
        },
    });

    let rendered = app
        .modal
        .rows
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("JIT Read-Only Leases"));
    assert!(rendered.contains("/mnt/workstation/Developer/alpha [RO] · /agent/4 (hm-10)"));
    assert!(rendered.contains("/mnt/workstation/Developer/beta [RO] · /agent/5 (hm-11)"));

    // Move selection right to `hm-11` and press `x` for one-click revocation.
    assert!(
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE))
            .is_none()
    );
    assert_eq!(app.modal.selected, 1);
    let action = app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(matches!(
        action,
        Some(FileBackedAction::RevokeHostGrant { ref grant_id }) if grant_id == "hm-11"
    ));

    // Completing revocation removes the lease from Status while leaving the active project intact.
    assert!(
        project_io::finish(
            &mut app,
            "/agent/1".into(),
            Some("/agent/1".into()),
            ProjectControl::Revoke {
                grant_id: "hm-11".into(),
            },
            Ok(ProjectControlResult::Revoked),
        )
        .is_none()
    );
    assert!(app.project.is_some());
    assert_eq!(app.status_diagnostics.jit_leases.len(), 1);
    assert_eq!(app.status_diagnostics.jit_leases[0].id, "hm-10");
    assert_eq!(app.modal.selected, 0);

    // `/leases revoke hm-10` dispatches direct host grant revocation for JIT leases.
    let cmd_action = app.handle_command("/leases revoke hm-10");
    assert!(matches!(
        cmd_action,
        Some(FileBackedAction::RevokeHostGrant { ref grant_id }) if grant_id == "hm-10"
    ));

    // `/leases revoke proj-1` refuses to bypass the active project's cwd handoff.
    assert!(app.handle_command("/leases revoke proj-1").is_none());
    assert!(
        app.notice
            .as_deref()
            .is_some_and(|n| n.contains("/project revoke"))
    );
}

#[tokio::test]
async fn jit_lease_revocation_rejects_non_jit_project_grants_fail_closed() {
    let fs = Arc::new(MemFs::writable());
    let nodes = [
        (Fid::ROOT, Fid::new(20), "mnt", FileKind::Dir),
        (Fid::new(20), Fid::new(21), "host-mount", FileKind::Dir),
        (Fid::new(21), Fid::new(22), "grants", FileKind::Dir),
        (Fid::new(22), Fid::new(23), "hm-jit", FileKind::Dir),
        (Fid::new(23), Fid::new(24), "record", FileKind::File),
        (Fid::new(22), Fid::new(25), "hm-proj", FileKind::Dir),
        (Fid::new(25), Fid::new(26), "record", FileKind::File),
    ];
    for (parent, fid, name, kind) in nodes {
        fs.create(parent, fid, name, kind).await.unwrap();
    }
    for (_, fid, _, _) in nodes {
        fs.clunk(fid).await.unwrap();
    }
    let shell = alan_shell::Shell::new(InProcessTransport::new(fs));

    shell
        .write(
            "/mnt/host-mount/grants/hm-jit/record",
            &serde_json::to_vec(&serde_json::json!({
                "id": "hm-jit",
                "label": "alpha",
                "namespace_path": "/mnt/workstation/Developer/alpha",
                "access": "read_only",
                "provenance": JIT_RO_LEASE_PROVENANCE,
                "active": true,
                "owner_pid": 7
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    shell
        .write(
            "/mnt/host-mount/grants/hm-proj/record",
            &serde_json::to_vec(&serde_json::json!({
                "id": "hm-proj",
                "label": "work",
                "namespace_path": "/mnt/work",
                "access": "read_write",
                "provenance": "local-user",
                "active": true
            }))
            .unwrap(),
        )
        .await
        .unwrap();

    assert!(
        project_io::verify_jit_ro_lease_grant(&shell, "hm-jit")
            .await
            .is_ok()
    );
    let err = project_io::verify_jit_ro_lease_grant(&shell, "hm-proj")
        .await
        .expect_err("non-JIT project grant must be rejected by JIT lease revocation");
    assert!(err.contains("/project revoke"));
    assert!(
        project_io::verify_jit_ro_lease_grant(&shell, "../etc")
            .await
            .is_err()
    );
}
