use std::sync::Arc;
use std::time::Duration;

use alan_ap::{
    ErrorCode, Fid, FileServer, ImportedFileServer, InProcessTransport, OpenMode, Request,
    Response, WireError,
};
use alan_kernel::{Access, Credentials, LiveNamespace, Namespace, Pid, ProcFs, Status};
use alan_shell::Shell;
use async_trait::async_trait;
use tokio::io::{BufReader, duplex};
use tokio::sync::Mutex;

use super::{
    REMOTE_ACCESS_EXECUTABLE, RemoteAccessConfig, RemoteAccessService, RemoteHandoffReceipt,
    RemoteLeaseStatus, RemotePeerProvenance, RemoteTransportRevocationHook, SHELL_EXECUTABLE,
};
use crate::{LocalEntryService, process_spawn::spawn_process};

struct RecordingRevocationHook {
    revoked: Mutex<Vec<String>>,
}

impl RecordingRevocationHook {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            revoked: Mutex::new(Vec::new()),
        })
    }

    async fn revoked_peers(&self) -> Vec<String> {
        self.revoked.lock().await.clone()
    }
}

#[async_trait]
impl RemoteTransportRevocationHook for RecordingRevocationHook {
    async fn on_peer_revoked(&self, peer_id: &str) -> Result<(), ErrorCode> {
        self.revoked.lock().await.push(peer_id.to_string());
        Ok(())
    }
}

async fn setup_fixture(
    config: RemoteAccessConfig,
) -> (
    ProcFs,
    Pid,
    Arc<RemoteAccessService>,
    Arc<LocalEntryService>,
) {
    let procfs = ProcFs::new();
    let mut namespace = Namespace::new();
    namespace.mount(
        "/proc",
        InProcessTransport::new(Arc::new(procfs.for_spawner(
            None,
            Namespace::new(),
            Credentials::system(),
        ))),
        Access::ReadWrite,
    );
    for executable in [
        "/bin/local-entry-service",
        REMOTE_ACCESS_EXECUTABLE,
        SHELL_EXECUTABLE,
        "/bin/alan-agent",
    ] {
        namespace.mount(
            executable,
            InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
            Access::ReadOnly,
        );
    }
    let system = LiveNamespace::new(namespace);
    let local_service_pid = spawn_process(
        &procfs,
        None,
        system.clone(),
        Credentials::system(),
        "/bin/local-entry-service",
    )
    .await
    .expect("spawn local-entry-service");
    let local_entry = LocalEntryService::new(procfs.clone(), system.clone());
    local_entry
        .set_service_pid(local_service_pid)
        .await
        .expect("set local service pid");

    let remote_service_pid = spawn_process(
        &procfs,
        None,
        system.clone(),
        Credentials::system(),
        REMOTE_ACCESS_EXECUTABLE,
    )
    .await
    .expect("spawn remote-access-service");
    let remote_access = RemoteAccessService::new(procfs.clone(), system, None, config);
    remote_access.set_service_pid(remote_service_pid).await;
    remote_access.init_local_view().await;

    (procfs, remote_service_pid, remote_access, local_entry)
}

async fn clone_bootstrap(transport: &InProcessTransport) -> String {
    transport
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(90),
            names: vec!["new".to_string(), "clone".to_string()],
        })
        .await
        .expect("walk new/clone");
    transport
        .call(Request::Open {
            fid: Fid::new(90),
            mode: OpenMode::Read,
        })
        .await
        .expect("open new/clone");
    let Response::Read { data } = transport
        .call(Request::Read {
            fid: Fid::new(90),
            offset: 0,
            count: 64,
        })
        .await
        .expect("read new/clone")
    else {
        panic!("expected Read response");
    };
    transport
        .call(Request::Clunk { fid: Fid::new(90) })
        .await
        .expect("clunk new/clone");
    String::from_utf8(data)
        .expect("utf8 bootstrap id")
        .trim()
        .to_string()
}

fn peer(id: &str, label: &str, path: &str) -> RemotePeerProvenance {
    RemotePeerProvenance {
        peer_id: id.to_string(),
        device_label: label.to_string(),
        transport_path: path.to_string(),
        role: super::PeerRole::Standard,
    }
}

#[tokio::test]
async fn one_shot_handoff_creates_neutral_shell_and_lineage_local_remote_context() {
    let (procfs, service_pid, service, local_entry) =
        setup_fixture(RemoteAccessConfig::default()).await;
    let peer_a = peer("node-alpha", "MacBook Air", "iroh-direct");
    let bootstrap_server = service.bootstrap_server_for_peer(peer_a.clone());
    let transport = InProcessTransport::new(bootstrap_server);
    let shell = Shell::new(transport.clone());

    let boot_id = clone_bootstrap(&transport).await;
    let initial_status = String::from_utf8(
        shell
            .cat(&format!("/new/{boot_id}/status"))
            .await
            .expect("read pending status"),
    )
    .expect("utf8 status");
    assert_eq!(initial_status.trim(), "pending");

    // Start blocking handoff read before submitting request.
    let handoff_shell = Shell::new(transport.clone());
    let handoff_path = format!("/new/{boot_id}/handoff");
    let handoff_task = tokio::spawn(async move { handoff_shell.cat(&handoff_path).await });
    tokio::task::yield_now().await;
    assert!(
        !handoff_task.is_finished(),
        "handoff must block until request is committed"
    );

    shell
        .write(&format!("/new/{boot_id}/request"), b"{}")
        .await
        .expect("submit bootstrap request");

    let receipt_bytes = handoff_task
        .await
        .expect("join handoff task")
        .expect("handoff read");
    let receipt: RemoteHandoffReceipt =
        serde_json::from_slice(&receipt_bytes).expect("parse handoff receipt");
    assert_eq!(receipt.bootstrap_id, boot_id);
    assert_eq!(receipt.peer_id, "node-alpha");

    // Bootstrap instance is consumed: status reports consumed, second handoff and cancel fail.
    let consumed_status = String::from_utf8(
        shell
            .cat(&format!("/new/{boot_id}/status"))
            .await
            .expect("read consumed status"),
    )
    .expect("utf8 status");
    assert_eq!(consumed_status.trim(), "consumed");
    assert!(shell.cat(&format!("/new/{boot_id}/handoff")).await.is_err());
    assert!(
        shell
            .write(&format!("/new/{boot_id}/ctl"), b"cancel")
            .await
            .is_err()
    );

    // Attach to the handed-off namespace root and inspect neutral process + /mnt/remote.
    let attachment = service
        .attach_lease(&peer_a, &receipt.lease_id)
        .await
        .expect("attach handed-off lease");
    assert_eq!(attachment.entry_pid.as_u64(), receipt.entry_pid);
    let remote_shell = Shell::new(InProcessTransport::new(attachment.namespace));

    let parent_pid = String::from_utf8(
        remote_shell
            .cat(&format!("/proc/{}/parent", receipt.entry_pid))
            .await
            .expect("read entry parent"),
    )
    .expect("utf8 parent");
    assert_eq!(parent_pid.trim(), service_pid.as_u64().to_string());
    assert_eq!(
        procfs.try_observe_process_lifecycle(Pid::new(receipt.entry_pid)),
        Some((Status::Running, None))
    );

    // Remote context is mounted at /mnt/remote inside the remote lineage.
    assert_eq!(
        String::from_utf8(
            remote_shell
                .cat("/mnt/remote/peer_id")
                .await
                .expect("peer_id")
        )
        .expect("utf8")
        .trim(),
        "node-alpha"
    );
    assert_eq!(
        String::from_utf8(
            remote_shell
                .cat("/mnt/remote/device_label")
                .await
                .expect("device_label")
        )
        .expect("utf8")
        .trim(),
        "MacBook Air"
    );
    assert_eq!(
        String::from_utf8(
            remote_shell
                .cat("/mnt/remote/transport_path")
                .await
                .expect("transport_path")
        )
        .expect("utf8")
        .trim(),
        "iroh-direct"
    );

    // Unrelated local process receives no view of /mnt/remote.
    let (_, _, local_ns) = local_entry
        .create_and_handoff()
        .await
        .expect("create local shell");
    let local_shell = Shell::new(InProcessTransport::new(local_ns));
    assert!(local_shell.cat("/mnt/remote/peer_id").await.is_err());
}

#[tokio::test]
async fn pre_handoff_cancellation_leaves_no_orphans() {
    let (procfs, _, service, _) = setup_fixture(RemoteAccessConfig::default()).await;
    let peer_a = peer("node-cancel", "iPad", "iroh-relay");
    let transport = InProcessTransport::new(service.bootstrap_server_for_peer(peer_a));
    let shell = Shell::new(transport.clone());

    // Case 1: cancel while pending (before request).
    let b1 = clone_bootstrap(&transport).await;
    shell
        .write(&format!("/new/{b1}/ctl"), b"cancel")
        .await
        .expect("cancel pending bootstrap");
    let status = String::from_utf8(
        shell
            .cat(&format!("/new/{b1}/status"))
            .await
            .expect("status"),
    )
    .expect("utf8");
    assert_eq!(status.trim(), "cancelled");
    assert!(shell.cat(&format!("/new/{b1}/handoff")).await.is_err());
    assert!(service.list_leases().await.is_empty());

    // Case 2: cancel after request created a process, before handoff is delivered.
    let b2 = clone_bootstrap(&transport).await;
    shell
        .write(&format!("/new/{b2}/request"), b"{}")
        .await
        .expect("submit request");
    let leases_before = service.list_leases().await;
    assert_eq!(leases_before.len(), 1);
    let created_pid = Pid::new(leases_before[0].entry_pid);
    assert_eq!(
        procfs.try_observe_process_lifecycle(created_pid),
        Some((Status::Running, None))
    );

    shell
        .write(&format!("/new/{b2}/ctl"), b"cancel")
        .await
        .expect("cancel ready pre-handoff bootstrap");
    assert_eq!(
        procfs.try_observe_process_lifecycle(created_pid),
        Some((Status::Exited, Some(130)))
    );
    assert!(service.list_leases().await.is_empty());
    assert!(shell.cat(&format!("/new/{b2}/handoff")).await.is_err());
}

#[tokio::test]
async fn transport_drop_and_lease_reattachment_resumes_stream_without_replay() {
    let (procfs, _, service, _) = setup_fixture(RemoteAccessConfig::default()).await;
    let peer_wifi = peer("node-macbook", "MacBook Pro", "iroh-direct");
    let peer_other = peer("node-stranger", "Other Mac", "iroh-direct");
    let bootstrap_transport =
        InProcessTransport::new(service.bootstrap_server_for_peer(peer_wifi.clone()));
    let bootstrap_shell = Shell::new(bootstrap_transport.clone());

    let boot_id = clone_bootstrap(&bootstrap_transport).await;
    bootstrap_shell
        .write(&format!("/new/{boot_id}/request"), b"{}")
        .await
        .expect("request");
    let receipt: RemoteHandoffReceipt = serde_json::from_slice(
        &bootstrap_shell
            .cat(&format!("/new/{boot_id}/handoff"))
            .await
            .expect("handoff"),
    )
    .expect("receipt");

    // Attach over a duplex byte stream (simulating Iroh QUIC stream #1).
    let attachment1 = service
        .attach_lease(&peer_wifi, &receipt.lease_id)
        .await
        .expect("initial attach");
    let (client_io, server_io) = duplex(16 * 1024);
    let (server_read, server_write) = tokio::io::split(server_io);
    let svc_clone = Arc::clone(&service);
    let server_task = tokio::spawn(async move {
        svc_clone
            .serve_attached_namespace(attachment1, BufReader::new(server_read), server_write)
            .await
    });

    let (client_read, client_write) = tokio::io::split(client_io);
    let imported1 = Arc::new(ImportedFileServer::new(
        BufReader::new(client_read),
        client_write,
    ));
    let remote_shell1 = Shell::new(InProcessTransport::new(imported1.clone()));

    // Spawn a long-lived child process beneath the Remote Entry Process and write chunk 1.
    let child_pid = spawn_process(
        &procfs,
        Some(Pid::new(receipt.entry_pid)),
        LiveNamespace::new(Namespace::new()),
        Credentials::user("alan"),
        "/bin/alan-agent",
    )
    .await
    .expect("spawn child");
    let output_path = format!("/proc/{}/io/output", child_pid.as_u64());
    remote_shell1
        .write(&output_path, b"chunk-1\n")
        .await
        .expect("write chunk 1");
    let fid1 = Fid::new(300);
    let output_names: Vec<String> = output_path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    imported1
        .walk(Fid::ROOT, fid1, &output_names)
        .await
        .expect("walk output 1");
    imported1
        .open(fid1, OpenMode::Read)
        .await
        .expect("open output 1");
    let first_read = imported1.read(fid1, 0, 1024).await.expect("read chunk 1");
    imported1.clunk(fid1).await.expect("clunk output 1");
    assert_eq!(first_read, b"chunk-1\n");
    let saved_offset = first_read.len() as u64;

    // Simulate network drop by dropping client transport.
    drop(remote_shell1);
    drop(imported1);
    let _ = server_task.await;

    // Lease is now detached, process & child remain alive, and lease is discoverable via `leases/`.
    assert_eq!(
        procfs.try_observe_process_lifecycle(Pid::new(receipt.entry_pid)),
        Some((Status::Running, None))
    );
    assert_eq!(
        procfs.try_observe_process_lifecycle(child_pid),
        Some((Status::Running, None))
    );
    let lease_listing =
        String::from_utf8(bootstrap_shell.cat("/leases").await.expect("list leases"))
            .expect("utf8");
    assert_eq!(lease_listing.trim(), receipt.lease_id);
    let lease_status = String::from_utf8(
        bootstrap_shell
            .cat(&format!("/leases/{}/status", receipt.lease_id))
            .await
            .expect("lease status"),
    )
    .expect("utf8");
    assert_eq!(lease_status.trim(), "detached");

    // Another peer cannot discover or attach this lease.
    let other_shell = Shell::new(InProcessTransport::new(
        service.bootstrap_server_for_peer(peer_other.clone()),
    ));
    assert!(
        String::from_utf8(other_shell.cat("/leases").await.expect("other leases"))
            .expect("utf8")
            .trim()
            .is_empty()
    );
    assert_eq!(
        service
            .attach_lease(&peer_other, &receipt.lease_id)
            .await
            .err(),
        Some(ErrorCode::NoAccess)
    );

    // Reattach over a new transport path (e.g. cellular relay) and resume stream from saved offset.
    let peer_relay = peer(
        "node-macbook",
        "MacBook Pro",
        "iroh-relay:https://relay.example",
    );
    let attachment2 = service
        .attach_lease(&peer_relay, &receipt.lease_id)
        .await
        .expect("reattach lease");
    let remote_shell2 = Shell::new(InProcessTransport::new(attachment2.namespace.clone()));

    // Write second chunk and verify reading from saved_offset returns ONLY chunk-2 (no replay).
    remote_shell2
        .write(&output_path, b"chunk-2\n")
        .await
        .expect("write chunk 2");
    let fid = Fid::new(301);
    let names: Vec<String> = output_path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    attachment2
        .namespace
        .walk(Fid::ROOT, fid, &names)
        .await
        .expect("walk output");
    attachment2
        .namespace
        .open(fid, OpenMode::Read)
        .await
        .expect("open output");
    let resumed = attachment2
        .namespace
        .read(fid, saved_offset, 1024)
        .await
        .expect("resume read from saved offset");
    attachment2.namespace.clunk(fid).await.expect("clunk");
    assert_eq!(resumed, b"chunk-2\n");

    // Provenance at /mnt/remote reflects the updated transport path live.
    assert_eq!(
        String::from_utf8(
            remote_shell2
                .cat("/mnt/remote/transport_path")
                .await
                .expect("updated transport_path")
        )
        .expect("utf8")
        .trim(),
        "iroh-relay:https://relay.example"
    );
}

#[tokio::test]
async fn peer_revocation_terminates_entire_lineage_and_drops_active_stream() {
    let (procfs, _, service, local_entry) = setup_fixture(RemoteAccessConfig::default()).await;
    let hook = RecordingRevocationHook::new();
    service.set_revocation_hook(hook.clone()).await;

    let (_, local_pid, _) = local_entry
        .create_and_handoff()
        .await
        .expect("unrelated local process");

    let peer_a = peer("node-revoke", "Studio Mac", "iroh-direct");
    let bootstrap_transport =
        InProcessTransport::new(service.bootstrap_server_for_peer(peer_a.clone()));
    let bootstrap_shell = Shell::new(bootstrap_transport.clone());

    let boot_id = clone_bootstrap(&bootstrap_transport).await;
    bootstrap_shell
        .write(&format!("/new/{boot_id}/request"), b"{}")
        .await
        .expect("request");
    let receipt: RemoteHandoffReceipt = serde_json::from_slice(
        &bootstrap_shell
            .cat(&format!("/new/{boot_id}/handoff"))
            .await
            .expect("handoff"),
    )
    .expect("receipt");

    let attachment = service
        .attach_lease(&peer_a, &receipt.lease_id)
        .await
        .expect("attach");
    let (client_io, server_io) = duplex(16 * 1024);
    let (server_read, server_write) = tokio::io::split(server_io);
    let svc_clone = Arc::clone(&service);
    let server_task = tokio::spawn(async move {
        svc_clone
            .serve_attached_namespace(attachment, BufReader::new(server_read), server_write)
            .await
    });

    let (client_read, client_write) = tokio::io::split(client_io);
    let _imported = Arc::new(ImportedFileServer::new(
        BufReader::new(client_read),
        client_write,
    ));
    let child_pid = spawn_process(
        &procfs,
        Some(Pid::new(receipt.entry_pid)),
        LiveNamespace::new(Namespace::new()),
        Credentials::user("alan"),
        "/bin/alan-agent",
    )
    .await
    .expect("spawn child");
    let grandchild_pid = spawn_process(
        &procfs,
        Some(child_pid),
        LiveNamespace::new(Namespace::new()),
        Credentials::user("alan"),
        "/bin/alan-agent",
    )
    .await
    .expect("spawn grandchild");

    // Revoke peer immediately.
    let report = service.revoke_peer("node-revoke").await;
    assert_eq!(report.peer_id, "node-revoke");
    assert_eq!(report.revoked_leases, vec![receipt.lease_id.clone()]);
    assert!(
        report
            .terminated_pids
            .contains(&Pid::new(receipt.entry_pid))
    );
    assert!(report.terminated_pids.contains(&child_pid));
    assert!(report.terminated_pids.contains(&grandchild_pid));

    assert_eq!(
        procfs.try_observe_process_lifecycle(Pid::new(receipt.entry_pid)),
        Some((Status::Exited, Some(130)))
    );
    assert_eq!(
        procfs.try_observe_process_lifecycle(child_pid),
        Some((Status::Exited, Some(130)))
    );
    assert_eq!(
        procfs.try_observe_process_lifecycle(grandchild_pid),
        Some((Status::Exited, Some(130)))
    );
    assert_eq!(
        procfs.try_observe_process_lifecycle(local_pid),
        Some((Status::Running, None))
    );
    assert_eq!(hook.revoked_peers().await, vec!["node-revoke".to_string()]);

    // Active exported stream exits immediately with WireError::Closed.
    let stream_result = server_task.await.expect("join server task");
    assert!(matches!(stream_result, Err(WireError::Closed)));

    // Reattachment fails closed.
    assert_eq!(
        service.attach_lease(&peer_a, &receipt.lease_id).await.err(),
        Some(ErrorCode::NoAccess)
    );
}

#[tokio::test]
async fn lease_expiry_terminates_remote_lineage() {
    let config = RemoteAccessConfig {
        default_lease_ttl: Duration::from_millis(40),
        min_lease_ttl: Duration::from_millis(20),
        max_lease_ttl: Duration::from_secs(60),
        default_user: "alan".to_string(),
    };
    let (procfs, _, service, _) = setup_fixture(config).await;
    let peer_a = peer("node-expire", "Phone", "iroh-relay");
    let transport = InProcessTransport::new(service.bootstrap_server_for_peer(peer_a.clone()));
    let shell = Shell::new(transport.clone());

    let boot_id = clone_bootstrap(&transport).await;
    shell
        .write(&format!("/new/{boot_id}/request"), b"{}")
        .await
        .expect("request");
    let receipt: RemoteHandoffReceipt = serde_json::from_slice(
        &shell
            .cat(&format!("/new/{boot_id}/handoff"))
            .await
            .expect("handoff"),
    )
    .expect("receipt");

    tokio::time::sleep(Duration::from_millis(60)).await;
    let reports = service.expire_due_leases().await;
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].revoked_leases, vec![receipt.lease_id.clone()]);
    assert_eq!(
        procfs.try_observe_process_lifecycle(Pid::new(receipt.entry_pid)),
        Some((Status::Exited, Some(130)))
    );

    let leases = service.list_leases().await;
    assert_eq!(leases.len(), 1);
    assert_eq!(leases[0].status, RemoteLeaseStatus::Expired);
    assert_eq!(
        service.attach_lease(&peer_a, &receipt.lease_id).await.err(),
        Some(ErrorCode::NoAccess)
    );
}

#[tokio::test]
async fn active_attached_lease_renews_past_ttl_and_expires_after_disconnect() {
    let config = RemoteAccessConfig {
        default_lease_ttl: Duration::from_millis(80),
        min_lease_ttl: Duration::from_millis(40),
        max_lease_ttl: Duration::from_secs(60),
        default_user: "alan".to_string(),
    };
    let (procfs, _, service, _) = setup_fixture(config).await;
    let peer_a = peer("node-renew", "MacBook", "iroh-direct");
    let transport = InProcessTransport::new(service.bootstrap_server_for_peer(peer_a.clone()));
    let shell = Shell::new(transport.clone());

    let boot_id = clone_bootstrap(&transport).await;
    shell
        .write(&format!("/new/{boot_id}/request"), b"{}")
        .await
        .expect("request");
    let receipt: RemoteHandoffReceipt = serde_json::from_slice(
        &shell
            .cat(&format!("/new/{boot_id}/handoff"))
            .await
            .expect("handoff"),
    )
    .expect("receipt");

    let attachment = service
        .attach_lease(&peer_a, &receipt.lease_id)
        .await
        .expect("attach");
    let (client_io, server_io) = duplex(16 * 1024);
    let (server_read, server_write) = tokio::io::split(server_io);
    let svc_clone = Arc::clone(&service);
    let server_task = tokio::spawn(async move {
        svc_clone
            .serve_attached_namespace(attachment, BufReader::new(server_read), server_write)
            .await
    });

    // Stay attached for 2x the TTL while running expiry sweeps: lease must stay alive.
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(45)).await;
        assert!(
            service.expire_due_leases().await.is_empty(),
            "actively attached lease must renew and never expire while connected"
        );
    }
    assert_eq!(
        procfs.try_observe_process_lifecycle(Pid::new(receipt.entry_pid)),
        Some((Status::Running, None))
    );

    // Drop transport -> bounded TTL survival window expires and terminates the lineage.
    drop(client_io);
    let _ = server_task.await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    let expired = service.expire_due_leases().await;
    assert_eq!(expired.len(), 1);
    assert_eq!(
        procfs.try_observe_process_lifecycle(Pid::new(receipt.entry_pid)),
        Some((Status::Exited, Some(130)))
    );
}

#[tokio::test]
async fn overlapping_reattach_keeps_lease_active_when_older_stream_closes() {
    let config = RemoteAccessConfig {
        default_lease_ttl: Duration::from_millis(80),
        min_lease_ttl: Duration::from_millis(40),
        max_lease_ttl: Duration::from_secs(60),
        default_user: "alan".to_string(),
    };
    let (procfs, _, service, _) = setup_fixture(config).await;
    let peer_a = peer("node-overlap", "MacBook", "iroh-direct");
    let transport = InProcessTransport::new(service.bootstrap_server_for_peer(peer_a.clone()));
    let shell = Shell::new(transport.clone());

    let boot_id = clone_bootstrap(&transport).await;
    shell
        .write(&format!("/new/{boot_id}/request"), b"{}")
        .await
        .expect("request");
    let receipt: RemoteHandoffReceipt = serde_json::from_slice(
        &shell
            .cat(&format!("/new/{boot_id}/handoff"))
            .await
            .expect("handoff"),
    )
    .expect("receipt");

    // Stream 1 attaches.
    let att1 = service
        .attach_lease(&peer_a, &receipt.lease_id)
        .await
        .expect("attach 1");
    let (client1, server1) = duplex(16 * 1024);
    let (r1, w1) = tokio::io::split(server1);
    let svc1 = Arc::clone(&service);
    let task1 = tokio::spawn(async move {
        svc1.serve_attached_namespace(att1, BufReader::new(r1), w1)
            .await
    });

    // Stream 2 reattaches BEFORE stream 1 closes.
    let att2 = service
        .attach_lease(&peer_a, &receipt.lease_id)
        .await
        .expect("attach 2");
    let (client2, server2) = duplex(16 * 1024);
    let (r2, w2) = tokio::io::split(server2);
    let svc2 = Arc::clone(&service);
    let task2 = tokio::spawn(async move {
        svc2.serve_attached_namespace(att2, BufReader::new(r2), w2)
            .await
    });

    // Dropping stream 1 must NOT detach stream 2; stream 2 must keep renewing past TTL.
    drop(client1);
    let _ = task1.await;
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(45)).await;
        assert!(
            service.expire_due_leases().await.is_empty(),
            "closing stale stream 1 must not detach or expire active replacement stream 2"
        );
    }
    let leases = service.list_leases().await;
    assert_eq!(leases[0].status, RemoteLeaseStatus::Active);
    assert_eq!(
        procfs.try_observe_process_lifecycle(Pid::new(receipt.entry_pid)),
        Some((Status::Running, None))
    );

    drop(client2);
    let _ = task2.await;
}

#[tokio::test]
async fn bind_companion_lease_requires_active_lease_and_owner_companion_role() {
    let (_procfs, _, service, _) = setup_fixture(RemoteAccessConfig::default()).await;

    let std_peer = peer("node-std", "FriendMac", "iroh-direct");
    let companion_peer = RemotePeerProvenance {
        peer_id: "node-owner-mac".to_string(),
        device_label: "OwnerMac".to_string(),
        transport_path: "iroh-direct".to_string(),
        role: super::PeerRole::OwnerCompanion,
    };

    // Bootstrap leases for both peers.
    let std_transport =
        InProcessTransport::new(service.bootstrap_server_for_peer(std_peer.clone()));
    let std_shell = Shell::new(std_transport.clone());
    let std_boot = clone_bootstrap(&std_transport).await;
    std_shell
        .write(&format!("/new/{std_boot}/request"), b"{}")
        .await
        .expect("std request");
    let std_receipt: RemoteHandoffReceipt = serde_json::from_slice(
        &std_shell
            .cat(&format!("/new/{std_boot}/handoff"))
            .await
            .expect("std handoff"),
    )
    .expect("std receipt");

    let comp_transport =
        InProcessTransport::new(service.bootstrap_server_for_peer(companion_peer.clone()));
    let comp_shell = Shell::new(comp_transport.clone());
    let comp_boot = clone_bootstrap(&comp_transport).await;
    comp_shell
        .write(&format!("/new/{comp_boot}/request"), b"{}")
        .await
        .expect("comp request");
    let comp_receipt: RemoteHandoffReceipt = serde_json::from_slice(
        &comp_shell
            .cat(&format!("/new/{comp_boot}/handoff"))
            .await
            .expect("comp handoff"),
    )
    .expect("comp receipt");

    // Standard peer is always rejected even with an Active lease.
    let _std_att = service
        .attach_lease(&std_peer, &std_receipt.lease_id)
        .await
        .expect("attach std");
    assert_eq!(
        service
            .bind_companion_lease(&std_peer, &std_receipt.lease_id)
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );

    // OwnerCompanion succeeds ONLY while lease is Active.
    let comp_att = service
        .attach_lease(&companion_peer, &comp_receipt.lease_id)
        .await
        .expect("attach companion");
    let (client_stream, server_stream) = duplex(16 * 1024);
    let (r, w) = tokio::io::split(server_stream);
    let svc_bg = Arc::clone(&service);
    let serve_task = tokio::spawn(async move {
        svc_bg
            .serve_attached_namespace(comp_att, BufReader::new(r), w)
            .await
    });

    let (bind_id, _signal) = service
        .bind_companion_lease(&companion_peer, &comp_receipt.lease_id)
        .await
        .expect("active OwnerCompanion lease binds cleanly");
    service
        .verify_active_companion_lease(&companion_peer, &comp_receipt.lease_id)
        .await
        .expect("active OwnerCompanion lease verifies cleanly");
    service
        .unbind_companion_lease(&comp_receipt.lease_id, bind_id)
        .await;

    // Detach the primary attachment stream -> lease transitions Active -> Detached.
    drop(client_stream);
    let _ = serve_task.await;
    let leases = service.list_leases().await;
    let comp_lease = leases
        .iter()
        .find(|lease| lease.lease_id == comp_receipt.lease_id)
        .expect("companion lease tracked");
    assert_eq!(comp_lease.status, RemoteLeaseStatus::Detached);

    // Binding or refreshing a companion stream on a Detached lease MUST fail closed with NoAccess.
    assert_eq!(
        service
            .bind_companion_lease(&companion_peer, &comp_receipt.lease_id)
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        service
            .verify_active_companion_lease(&companion_peer, &comp_receipt.lease_id)
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
}

#[tokio::test]
async fn bootstrap_request_distinguishes_failed_untouched_and_empty_documents() {
    let (_, _, service, _) = setup_fixture(RemoteAccessConfig::default()).await;
    let fs = service.bootstrap_server_for_peer(peer("client", "test", "local"));
    let transport = InProcessTransport::new(fs.clone());
    let id = clone_bootstrap(&transport).await;
    let shell = Shell::new(transport);
    let fid = Fid::fresh();
    for mode in ["failed", "discarded", "untouched"] {
        fs.walk(
            Fid::ROOT,
            fid,
            &["new".into(), id.clone(), "request".into()],
        )
        .await
        .unwrap();
        fs.open(fid, OpenMode::Write).await.unwrap();
        if mode == "discarded" {
            fs.write(fid, 0, b"{}").await.unwrap();
            fs.discard(fid).await.unwrap();
        } else if mode == "failed" {
            fs.write(fid, 0, b"{}").await.unwrap();
            assert_eq!(
                fs.write(fid, u64::MAX, b"!").await,
                Err(ErrorCode::BadRequest)
            );
            assert_eq!(fs.clunk(fid).await, Err(ErrorCode::BadRequest));
        } else {
            fs.clunk(fid).await.unwrap();
        }
        let status = shell.cat(&format!("/new/{id}/status")).await.unwrap();
        assert_eq!(String::from_utf8(status).unwrap().trim(), "pending");
    }
    shell
        .write(&format!("/new/{id}/request"), b"")
        .await
        .unwrap();
    let status = shell.cat(&format!("/new/{id}/status")).await.unwrap();
    assert_ne!(String::from_utf8(status).unwrap().trim(), "pending");
}
