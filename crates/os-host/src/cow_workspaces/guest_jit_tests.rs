//! Behavior-driven tests for Tier A MicroVM Guest FUSE read-only projection of
//! Workstream-lifecycle-bound JIT Read-Only Leases over the real `serve_guest` +
//! `WireTransportClient` wire transport.

use std::sync::Arc;

use alan_ap::{ErrorCode, Fid, OpenMode, Request, Response, WireTransportClient};
use alan_kernel::{LiveNamespace, Namespace, Pid};
use alan_service_manager::{
    HostMountAccess, HostMountService, JIT_RO_LEASE_PROVENANCE, ProcessLaunchOrigin,
};
use tokio::io::BufReader;
use tokio::net::UnixStream;

use super::{guest_scope, serve_guest};
use crate::host_mounts::workstation::{
    WorkstationReadRootConfig, export_workstation_read_root, resolve_workstation_read_root,
};

async fn submit_jit_lease_request(
    service: &Arc<HostMountService>,
    pid: u64,
    namespace_path: &str,
) -> String {
    let transport = alan_ap::InProcessTransport::new(service.file_server_for_process(pid));
    transport
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(1),
            names: vec!["requests".into(), "clone".into()],
        })
        .await
        .unwrap();
    transport
        .call(Request::Open {
            fid: Fid::new(1),
            mode: OpenMode::ReadWrite,
        })
        .await
        .unwrap();
    let Response::Read { data } = transport
        .call(Request::Read {
            fid: Fid::new(1),
            offset: 0,
            count: 128,
        })
        .await
        .unwrap()
    else {
        panic!("expected request id");
    };
    let req_id = String::from_utf8(data).unwrap();
    let payload = serde_json::to_vec(&serde_json::json!({
        "namespace_path": namespace_path,
        "access": "read_only",
        "reason": "Tier A microVM sibling inspection",
    }))
    .unwrap();
    transport
        .call(Request::Write {
            fid: Fid::new(1),
            offset: 0,
            data: payload,
        })
        .await
        .unwrap();
    transport
        .call(Request::Clunk { fid: Fid::new(1) })
        .await
        .unwrap();
    req_id
}

#[tokio::test]
async fn tier_a_guest_fuse_projects_jit_ro_lease_under_secret_guard_and_invalidates_on_revoke_and_exit()
 {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("Developer/alpha/src")).unwrap();
    std::fs::write(
        home.path().join("Developer/alpha/src/lib.rs"),
        "pub fn guest_ok() {}\n",
    )
    .unwrap();
    std::fs::write(
        home.path().join("Developer/alpha/.env"),
        "SECRET=top-secret\n",
    )
    .unwrap();
    std::fs::create_dir_all(home.path().join(".ssh")).unwrap();
    std::fs::write(home.path().join(".ssh/id_ed25519"), "SSH-KEY").unwrap();

    let resolved = resolve_workstation_read_root(
        &WorkstationReadRootConfig::default(),
        Some(home.path()),
        &[],
    )
    .unwrap()
    .unwrap();
    let ws_export = export_workstation_read_root(&resolved).unwrap();

    let service = HostMountService::unavailable();
    let root_ns = LiveNamespace::new(Namespace::new());
    service.register_process_with_origin(Pid::new(1), root_ns, ProcessLaunchOrigin::UserInitiated);
    service
        .project_workstation_read_root(Pid::new(1), ws_export)
        .unwrap();

    // Case A: Workstream PID 2 derives a JIT RO Lease, projects into Tier A guest FUSE,
    // enforces Secret Guard, and invalidates an open fid immediately on user revocation.
    let ws_a_ns = LiveNamespace::new(Namespace::new());
    service
        .register_child_process_with_origin(
            Pid::new(1),
            Pid::new(2),
            ws_a_ns,
            &[],
            ProcessLaunchOrigin::UserInitiated,
        )
        .unwrap();
    let lease_a = submit_jit_lease_request(&service, 2, "/mnt/workstation/Developer/alpha").await;
    let grant_a = service.grant_record(&lease_a).unwrap();
    assert_eq!(grant_a.provenance, JIT_RO_LEASE_PROVENANCE);
    assert_eq!(grant_a.access, HostMountAccess::ReadOnly);

    let (guest_a, services_a) = guest_scope(&service, Pid::new(2)).unwrap();
    assert!(
        services_a
            .iter()
            .any(|p| p == "/mnt/workstation/Developer/alpha"),
        "guest scope services must advertise projected JIT RO lease: {services_a:?}"
    );
    let (mount_fs_a, guard_a) = guest_a.expect("guest MountFs projected for JIT RO lease");

    let (server_sock, client_sock) = UnixStream::pair().unwrap();
    let (srv_read, srv_write) = server_sock.into_split();
    let (cli_read, cli_write) = client_sock.into_split();
    let svc_for_server = Arc::clone(&service);
    let server_task = tokio::spawn(async move {
        let _ = serve_guest(
            BufReader::new(srv_read),
            srv_write,
            &mount_fs_a,
            move || svc_for_server.guest_projection_live(Pid::new(2), &guard_a),
        )
        .await;
    });

    let mut wire = WireTransportClient::new(BufReader::new(cli_read), cli_write);
    // Walk and open ordinary file over guest FUSE aP wire transport.
    let file_fid = Fid::new(10);
    wire.call(Request::Walk {
        fid: Fid::ROOT,
        newfid: file_fid,
        names: vec![
            "mnt".into(),
            "workstation".into(),
            "Developer".into(),
            "alpha".into(),
            "src".into(),
            "lib.rs".into(),
        ],
    })
    .await
    .unwrap();
    wire.call(Request::Open {
        fid: file_fid,
        mode: OpenMode::Read,
    })
    .await
    .unwrap();
    let Response::Read { data } = wire
        .call(Request::Read {
            fid: file_fid,
            offset: 0,
            count: 64,
        })
        .await
        .unwrap()
    else {
        panic!("expected read response");
    };
    assert_eq!(data, b"pub fn guest_ok() {}\n");

    // Writes through guest FUSE projection fail closed.
    let write_fid = Fid::new(11);
    wire.call(Request::Walk {
        fid: Fid::ROOT,
        newfid: write_fid,
        names: vec![
            "mnt".into(),
            "workstation".into(),
            "Developer".into(),
            "alpha".into(),
            "src".into(),
            "lib.rs".into(),
        ],
    })
    .await
    .unwrap();
    assert_eq!(
        wire.call(Request::Open {
            fid: write_fid,
            mode: OpenMode::Write,
        })
        .await,
        Err(ErrorCode::NoAccess)
    );
    wire.call(Request::Clunk { fid: write_fid }).await.unwrap();

    // Layer 2 `.env` returns SecretRedacted (mapped to EACCES by alan-guest-mount).
    let env_fid = Fid::new(12);
    wire.call(Request::Walk {
        fid: Fid::ROOT,
        newfid: env_fid,
        names: vec![
            "mnt".into(),
            "workstation".into(),
            "Developer".into(),
            "alpha".into(),
            ".env".into(),
        ],
    })
    .await
    .unwrap();
    assert_eq!(
        wire.call(Request::Open {
            fid: env_fid,
            mode: OpenMode::Read,
        })
        .await,
        Err(ErrorCode::SecretRedacted)
    );
    wire.call(Request::Clunk { fid: env_fid }).await.unwrap();

    // User revocation immediately invalidates the already-open guest FUSE fid.
    service.revoke(&lease_a, "local-user").unwrap();
    assert_eq!(
        wire.call(Request::Read {
            fid: file_fid,
            offset: 0,
            count: 64,
        })
        .await,
        Err(ErrorCode::NoAccess)
    );
    drop(wire);
    let _ = server_task.await;

    // Case B: Workstream PID 3 exits -> guest FUSE projection immediately invalidates.
    let ws_b_ns = LiveNamespace::new(Namespace::new());
    service
        .register_child_process_with_origin(
            Pid::new(1),
            Pid::new(3),
            ws_b_ns,
            &[],
            ProcessLaunchOrigin::UserInitiated,
        )
        .unwrap();
    let _lease_b = submit_jit_lease_request(&service, 3, "/mnt/workstation/Developer/alpha").await;
    let (guest_b, _) = guest_scope(&service, Pid::new(3)).unwrap();
    let (mount_fs_b, guard_b) = guest_b.expect("guest MountFs projected for PID 3");

    let (srv_b, cli_b) = UnixStream::pair().unwrap();
    let (srv_b_r, srv_b_w) = srv_b.into_split();
    let (cli_b_r, cli_b_w) = cli_b.into_split();
    let svc_b = Arc::clone(&service);
    let server_b = tokio::spawn(async move {
        let _ = serve_guest(BufReader::new(srv_b_r), srv_b_w, &mount_fs_b, move || {
            svc_b.guest_projection_live(Pid::new(3), &guard_b)
        })
        .await;
    });

    let mut wire_b = WireTransportClient::new(BufReader::new(cli_b_r), cli_b_w);
    let fid_b = Fid::new(20);
    wire_b
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: fid_b,
            names: vec![
                "mnt".into(),
                "workstation".into(),
                "Developer".into(),
                "alpha".into(),
                "src".into(),
                "lib.rs".into(),
            ],
        })
        .await
        .unwrap();
    wire_b
        .call(Request::Open {
            fid: fid_b,
            mode: OpenMode::Read,
        })
        .await
        .unwrap();
    assert!(
        wire_b
            .call(Request::Read {
                fid: fid_b,
                offset: 0,
                count: 64,
            })
            .await
            .is_ok()
    );

    service.unregister_process(Pid::new(3));
    assert_eq!(
        wire_b
            .call(Request::Read {
                fid: fid_b,
                offset: 0,
                count: 64,
            })
            .await,
        Err(ErrorCode::NoAccess)
    );
    drop(wire_b);
    let _ = server_b.await;
}

#[tokio::test]
async fn revoking_jit_ro_lease_invalidates_active_guard_without_bricking_pinned_guest_services() {
    use alan_ap::reference::MemFs;
    use alan_kernel::Access;

    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("Developer/alpha/src")).unwrap();
    std::fs::write(
        home.path().join("Developer/alpha/src/lib.rs"),
        "pub fn ok() {}\n",
    )
    .unwrap();

    let resolved = resolve_workstation_read_root(
        &WorkstationReadRootConfig::default(),
        Some(home.path()),
        &[],
    )
    .unwrap()
    .unwrap();
    let ws_export = export_workstation_read_root(&resolved).unwrap();

    let service = HostMountService::unavailable();
    let root_ns = LiveNamespace::new(Namespace::new());
    service.register_process_with_origin(Pid::new(1), root_ns, ProcessLaunchOrigin::UserInitiated);
    service
        .project_workstation_read_root(Pid::new(1), ws_export)
        .unwrap();

    // Workstream PID 2 has pinned guest service `/mnt/metrics`.
    let mut ws_ns_raw = Namespace::new();
    ws_ns_raw.mount(
        "/mnt/metrics",
        alan_ap::InProcessTransport::new(Arc::new(MemFs::with_read_only_file(
            "stats",
            b"ok\n".to_vec(),
        ))),
        Access::ReadOnly,
    );
    let ws_ns = LiveNamespace::new(ws_ns_raw);
    service
        .register_child_process_with_origin(
            Pid::new(1),
            Pid::new(2),
            ws_ns,
            &[],
            ProcessLaunchOrigin::UserInitiated,
        )
        .unwrap();
    service
        .bind_guest_services(Pid::new(2), &["/mnt/metrics".to_string()])
        .unwrap();

    // Acquire JIT RO Lease -> guest_scope projects both `/mnt/metrics` and `/mnt/workstation/Developer/alpha`.
    let lease_id = submit_jit_lease_request(&service, 2, "/mnt/workstation/Developer/alpha").await;
    let (guest_before, services_before) = guest_scope(&service, Pid::new(2)).unwrap();
    let (_, guard_before) = guest_before.expect("guest projection with pinned metrics + lease");
    assert!(services_before.iter().any(|s| s == "/mnt/metrics"));
    assert!(
        services_before
            .iter()
            .any(|s| s == "/mnt/workstation/Developer/alpha")
    );
    assert!(service.guest_projection_live(Pid::new(2), &guard_before));

    // User revokes JIT RO Lease -> old guard immediately fails closed, AND a fresh guest_projection
    // succeeds with `/mnt/metrics` intact (without the revoked lease).
    service.revoke(&lease_id, "local-user").unwrap();
    assert!(!service.guest_projection_live(Pid::new(2), &guard_before));
    let (guest_after, services_after) = guest_scope(&service, Pid::new(2))
        .expect("fresh guest_projection must succeed after revoking a JIT RO lease");
    let (_, guard_after) = guest_after.expect("pinned /mnt/metrics remains projected");
    assert!(services_after.iter().any(|s| s == "/mnt/metrics"));
    assert!(
        !services_after
            .iter()
            .any(|s| s == "/mnt/workstation/Developer/alpha")
    );
    assert!(service.guest_projection_live(Pid::new(2), &guard_after));

    // Cascade revocation of parent `/mnt/workstation` grant ALSO preserves pinned guest services.
    let lease_2 = submit_jit_lease_request(&service, 2, "/mnt/workstation/Developer/alpha").await;
    let (_, guard_2) = guest_scope(&service, Pid::new(2)).unwrap().0.unwrap();
    service
        .revoke(alan_service_manager::WORKSTATION_GRANT_ID, "local-user")
        .unwrap();
    assert!(!service.grant_record(&lease_2).unwrap().active);
    assert!(!service.guest_projection_live(Pid::new(2), &guard_2));
    let (guest_after_cascade, services_after_cascade) = guest_scope(&service, Pid::new(2))
        .expect("fresh guest_projection must succeed after parent workstation cascade revoke");
    assert!(guest_after_cascade.is_some());
    assert!(services_after_cascade.iter().any(|s| s == "/mnt/metrics"));
    assert!(
        !services_after_cascade
            .iter()
            .any(|s| s == "/mnt/workstation/Developer/alpha")
    );
}

#[tokio::test]
async fn revoked_during_walk_releases_reservation_and_during_read_hides_bytes() {
    use alan_ap::{FileServer, InProcessTransport, reference::MemFs};
    use alan_kernel::{Access, MountFs};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut namespace = Namespace::new();
    namespace.mount(
        "/mnt/metrics",
        InProcessTransport::new(Arc::new(MemFs::with_read_only_file("stats", b"observed"))),
        Access::ReadOnly,
    );
    let checks = AtomicUsize::new(1);
    let view = super::GuestProjection {
        root: Arc::new(MountFs::new(namespace)),
        authorized: || {
            checks
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
        },
    };
    let path = ["mnt".into(), "metrics".into(), "stats".into()];
    let fid = Fid::fresh();
    assert_eq!(
        view.walk(Fid::ROOT, fid, &path).await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(view.root.stat(fid).await, Err(ErrorCode::NotFound));
    checks.store(5, Ordering::SeqCst);
    view.walk(Fid::ROOT, fid, &path).await.unwrap();
    view.open(fid, OpenMode::Read).await.unwrap();
    assert_eq!(view.read(fid, 0, 4096).await, Err(ErrorCode::NoAccess));
    view.discard(fid).await.unwrap();
    assert_eq!(view.root.stat(fid).await, Err(ErrorCode::NotFound));
}
