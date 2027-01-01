//! Regression tests for `PeerRole::OwnerMobile` `/agent` Yield write gating,
//! `discard_all()` EOF/revocation safety, `clunk()` inner-fid cleanup on error,
//! `new/clone` double-open guard, per-peer pending bootstrap cap, and terminal pruning.

use std::sync::Arc;
use std::time::Duration;

use alan_agentfs::{AgentFs, AgentRootFs};
use alan_ap::{
    ErrorCode, Fid, FileServer, ImportedFileServer, InProcessTransport, OpenMode, Request,
    Response, WireError,
};
use alan_kernel::{Access, Credentials, LiveNamespace, Namespace, Pid, ProcFs};
use alan_shell::Shell;
use tokio::io::{BufReader, duplex};
use tokio::time::Instant;

use super::{
    MAX_PENDING_BOOTSTRAPS_PER_PEER, MAX_RETAINED_TERMINAL_ENTRIES, PeerRole,
    REMOTE_ACCESS_EXECUTABLE, RemoteAccessConfig, RemoteAccessService, RemoteHandoffReceipt,
    RemotePeerProvenance, SHELL_EXECUTABLE, TERMINAL_ENTRY_RETENTION, prune_terminal_entries,
};
use crate::process_spawn::spawn_process;

async fn setup_agent_fixture(
    config: RemoteAccessConfig,
) -> (
    ProcFs,
    Arc<AgentRootFs>,
    Arc<AgentFs>,
    Pid,
    Arc<RemoteAccessService>,
) {
    let procfs = ProcFs::new();
    let agent_root = Arc::new(AgentRootFs::new_with_process_events(
        Arc::new(procfs.clone()),
        Arc::new(procfs.clone()),
    ));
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
    namespace.mount(
        "/agent",
        InProcessTransport::new(agent_root.clone()),
        Access::ReadWrite,
    );
    for executable in [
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
    let remote_service_pid = spawn_process(
        &procfs,
        None,
        system.clone(),
        Credentials::system(),
        REMOTE_ACCESS_EXECUTABLE,
    )
    .await
    .expect("spawn remote-access-service");
    let root_agent_pid = spawn_process(
        &procfs,
        None,
        system.clone(),
        Credentials::system(),
        "/bin/alan-agent",
    )
    .await
    .expect("spawn root agent");
    let agent_fs = Arc::new(AgentFs::new());
    agent_root
        .bind_process(root_agent_pid.as_u64().to_string(), Arc::clone(&agent_fs))
        .await;
    agent_root
        .set_root_process(root_agent_pid.as_u64().to_string())
        .await;

    let remote_access = RemoteAccessService::new(
        procfs.clone(),
        system,
        Some(Arc::clone(&agent_root)),
        config,
    );
    remote_access.set_service_pid(remote_service_pid).await;
    remote_access.init_local_view().await;

    (procfs, agent_root, agent_fs, root_agent_pid, remote_access)
}

async fn bootstrap_lease(
    service: &Arc<RemoteAccessService>,
    peer: &RemotePeerProvenance,
) -> RemoteHandoffReceipt {
    let transport = InProcessTransport::new(service.bootstrap_server_for_peer(peer.clone()));
    let shell = Shell::new(transport.clone());
    let raw_id = shell.cat("/new/clone").await.expect("clone bootstrap");
    let boot_id = String::from_utf8(raw_id).expect("utf8").trim().to_string();
    shell
        .write(&format!("/new/{boot_id}/request"), b"{}")
        .await
        .expect("submit bootstrap request");
    let receipt_bytes = shell
        .cat(&format!("/new/{boot_id}/handoff"))
        .await
        .expect("handoff");
    serde_json::from_slice(&receipt_bytes).expect("parse receipt")
}

fn peer_with_role(id: &str, role: PeerRole) -> RemotePeerProvenance {
    RemotePeerProvenance {
        peer_id: id.to_string(),
        device_label: format!("dev-{id}"),
        transport_path: "iroh-direct".to_string(),
        role,
    }
}

#[tokio::test]
async fn human_only_yield_writes_require_owner_mobile_role() {
    let (_, _, agent_fs, _, service) = setup_agent_fixture(RemoteAccessConfig::default()).await;

    // Seed three distinct Yield requests on /agent/root:
    // r1: human-only host mount grant
    // r2: confirmation / approval
    // r3: ordinary non-human-only input question
    agent_fs
        .restore_pending_request(
            "r1",
            "host_mount_grant",
            "Grant read-write access to /repo?",
            r#"{"human_only":true,"options":["approve","reject"]}"#,
        )
        .await
        .expect("seed r1");
    agent_fs
        .restore_pending_request(
            "r2",
            "confirmation",
            "Approve pushing branch?",
            r#"{"title":"Approve push","options":["approve","reject"]}"#,
        )
        .await
        .expect("seed r2");
    agent_fs
        .restore_pending_request(
            "r3",
            "structured_input",
            "Which branch name should I use?",
            r#"{"title":"Branch name"}"#,
        )
        .await
        .expect("seed r3");

    let std_peer = peer_with_role("peer-std", PeerRole::Standard);
    let comp_peer = peer_with_role("peer-comp", PeerRole::OwnerCompanion);
    let mob_peer = peer_with_role("peer-mob", PeerRole::OwnerMobile);

    let std_receipt = bootstrap_lease(&service, &std_peer).await;
    let comp_receipt = bootstrap_lease(&service, &comp_peer).await;
    let mob_receipt = bootstrap_lease(&service, &mob_peer).await;

    let std_att = service
        .attach_lease(&std_peer, &std_receipt.lease_id)
        .await
        .expect("attach standard");
    let comp_att = service
        .attach_lease(&comp_peer, &comp_receipt.lease_id)
        .await
        .expect("attach companion");
    let mob_att = service
        .attach_lease(&mob_peer, &mob_receipt.lease_id)
        .await
        .expect("attach mobile");

    let std_shell = Shell::new(InProcessTransport::new(std_att.namespace));
    let comp_shell = Shell::new(InProcessTransport::new(comp_att.namespace));
    let mob_shell = Shell::new(InProcessTransport::new(mob_att.namespace));

    // Standard and OwnerCompanion peers are rejected with NoAccess on human-only / confirmation Yields.
    assert_eq!(
        std_shell
            .write(
                "/agent/root/requests/r1/response",
                br#"{"choice":"approve"}"#
            )
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        std_shell
            .write(
                "/agent/root/requests/r2/response",
                br#"{"choice":"approve"}"#
            )
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        comp_shell
            .write(
                "/agent/root/requests/r1/response",
                br#"{"choice":"approve"}"#
            )
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );

    // Neither r1 nor r2 was mutated.
    assert_eq!(
        String::from_utf8(
            mob_shell
                .cat("/agent/root/requests/r1/status")
                .await
                .expect("r1 status")
        )
        .expect("utf8")
        .trim(),
        "pending"
    );
    assert_eq!(
        String::from_utf8(
            mob_shell
                .cat("/agent/root/requests/r2/status")
                .await
                .expect("r2 status")
        )
        .expect("utf8")
        .trim(),
        "pending"
    );

    // Standard peer CAN answer a non-human-only input question Yield.
    std_shell
        .write("/agent/root/requests/r3/response", b"feat/clean-branch")
        .await
        .expect("standard peer can answer ordinary input yield");
    assert_eq!(
        String::from_utf8(
            std_shell
                .cat("/agent/root/requests/r3/status")
                .await
                .expect("r3 status")
        )
        .expect("utf8")
        .trim(),
        "answered"
    );

    // OwnerMobile peer CAN resolve both human-only grant and confirmation Yields.
    mob_shell
        .write(
            "/agent/root/requests/r1/response",
            br#"{"choice":"approve"}"#,
        )
        .await
        .expect("owner_mobile resolves host_mount_grant");
    mob_shell
        .write(
            "/agent/root/requests/r2/response",
            br#"{"choice":"approve"}"#,
        )
        .await
        .expect("owner_mobile resolves confirmation");
    assert_eq!(
        String::from_utf8(
            mob_shell
                .cat("/agent/root/requests/r1/status")
                .await
                .expect("r1 answered")
        )
        .expect("utf8")
        .trim(),
        "answered"
    );
    assert_eq!(
        String::from_utf8(
            mob_shell
                .cat("/agent/root/requests/r2/status")
                .await
                .expect("r2 answered")
        )
        .expect("utf8")
        .trim(),
        "answered"
    );
}

#[tokio::test]
async fn serve_attached_namespace_discards_all_without_committing_on_eof_or_revoke() {
    let (_, _, agent_fs, _, service) = setup_agent_fixture(RemoteAccessConfig::default()).await;
    agent_fs
        .restore_pending_request(
            "r1",
            "confirmation",
            "Approve deploy?",
            r#"{"human_only":true,"options":["approve","reject"]}"#,
        )
        .await
        .expect("seed r1");

    let mob = peer_with_role("peer-eof", PeerRole::OwnerMobile);
    let receipt = bootstrap_lease(&service, &mob).await;
    let attachment = service
        .attach_lease(&mob, &receipt.lease_id)
        .await
        .expect("attach");
    let (client_io, server_io) = duplex(16 * 1024);
    let (sr, sw) = tokio::io::split(server_io);
    let svc_bg = Arc::clone(&service);
    let server_task = tokio::spawn(async move {
        svc_bg
            .serve_attached_namespace(attachment, BufReader::new(sr), sw)
            .await
    });

    let (cr, cw) = tokio::io::split(client_io);
    let imported = Arc::new(ImportedFileServer::new(BufReader::new(cr), cw));

    // Open io/input and requests/r1/response for write, buffer uncommitted bytes,
    // AND acquire an exclusive write lease on io/input, then drop the transport WITHOUT clunking.
    let input_fid = Fid::new(11);
    imported
        .walk(
            Fid::ROOT,
            input_fid,
            &["agent".into(), "root".into(), "io".into(), "input".into()],
        )
        .await
        .expect("walk io/input");
    imported
        .open(input_fid, OpenMode::WriteExclusive)
        .await
        .expect("open io/input WriteExclusive");
    imported
        .write(input_fid, 0, b"half-written-turn-never-clunked")
        .await
        .expect("buffer partial input");

    let yield_fid = Fid::new(12);
    imported
        .walk(
            Fid::ROOT,
            yield_fid,
            &[
                "agent".into(),
                "root".into(),
                "requests".into(),
                "r1".into(),
                "response".into(),
            ],
        )
        .await
        .expect("walk r1/response");
    imported
        .open(yield_fid, OpenMode::Write)
        .await
        .expect("open r1/response");
    imported
        .write(yield_fid, 0, br#"{"choice":"approve"}"#)
        .await
        .expect("buffer uncommitted yield response");

    // Abrupt EOF (drop client transport with open uncommitted fids).
    drop(imported);
    let _ = server_task.await;

    // Verify zero uncommitted writes were committed AND the exclusive lease was released by discard_all().
    let probe_att = service
        .attach_lease(&mob, &receipt.lease_id)
        .await
        .expect("reattach after EOF");
    let probe_shell = Shell::new(InProcessTransport::new(probe_att.namespace.clone()));
    assert!(
        probe_shell
            .cat("/agent/root/io/input")
            .await
            .expect("read io/input")
            .is_empty(),
        "abrupt EOF discard_all must never commit uncommitted io/input buffer"
    );
    assert_eq!(
        String::from_utf8(
            probe_shell
                .cat("/agent/root/requests/r1/status")
                .await
                .expect("read r1 status")
        )
        .expect("utf8")
        .trim(),
        "pending",
        "abrupt EOF discard_all must never commit uncommitted Yield response"
    );

    // Acquiring WriteExclusive on io/input must succeed immediately because discard_all released the old lease.
    let probe_fid = Fid::new(20);
    probe_att
        .namespace
        .walk(
            Fid::ROOT,
            probe_fid,
            &["agent".into(), "root".into(), "io".into(), "input".into()],
        )
        .await
        .expect("walk probe fid");
    probe_att
        .namespace
        .open(probe_fid, OpenMode::WriteExclusive)
        .await
        .expect("WriteExclusive lease must be released by discard_all on EOF");
    probe_att.namespace.clunk(probe_fid).await.expect("clunk");

    // Now verify revocation drops active stream, runs discard_all without committing buffered writes.
    let (client_io2, server_io2) = duplex(16 * 1024);
    let (sr2, sw2) = tokio::io::split(server_io2);
    let svc_bg2 = Arc::clone(&service);
    let server_task2 = tokio::spawn(async move {
        svc_bg2
            .serve_attached_namespace(probe_att, BufReader::new(sr2), sw2)
            .await
    });
    let (cr2, cw2) = tokio::io::split(client_io2);
    let imported2 = Arc::new(ImportedFileServer::new(BufReader::new(cr2), cw2));
    let rev_fid = Fid::new(21);
    imported2
        .walk(
            Fid::ROOT,
            rev_fid,
            &["agent".into(), "root".into(), "io".into(), "input".into()],
        )
        .await
        .expect("walk before revoke");
    imported2
        .open(rev_fid, OpenMode::WriteExclusive)
        .await
        .expect("open before revoke");
    imported2
        .write(rev_fid, 0, b"buffered-before-revoke")
        .await
        .expect("buffer before revoke");

    let _ = service.revoke_peer(&mob.peer_id).await;
    let stream_res = server_task2.await.expect("join server task 2");
    assert!(matches!(stream_res, Err(WireError::Closed)));
    drop(imported2);

    // Neither uncommitted write landed on AgentFs, and local client can acquire WriteExclusive immediately.
    let verify_fid = Fid::new(22);
    agent_fs
        .walk(Fid::ROOT, verify_fid, &["io".into(), "input".into()])
        .await
        .expect("walk agent_fs io/input");
    agent_fs
        .open(verify_fid, OpenMode::WriteExclusive)
        .await
        .expect("WriteExclusive lease must be released by discard_all on revocation");
    agent_fs.clunk(verify_fid).await.expect("clunk");
    let raw_in = Shell::new(InProcessTransport::new(agent_fs))
        .cat("/io/input")
        .await
        .expect("read io/input");
    assert!(raw_in.is_empty());
}

#[tokio::test]
async fn lease_agent_clunk_discards_inner_fid_on_validation_error() {
    let (_, agent_root, _, _, service) = setup_agent_fixture(RemoteAccessConfig::default()).await;
    let (_revoked_tx, revoked_rx) = tokio::sync::watch::channel(false);
    let server = super::file_server::RemoteBootstrapFileServer::for_lease_agent(
        Arc::clone(&service),
        &agent_root,
        PeerRole::Standard,
        Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::new())),
        Arc::new(tokio::sync::Mutex::new(())),
        revoked_rx,
    );

    let fid = Fid::new(77);
    let path = vec!["root".into(), "io".into(), "input".into()];
    server
        .walk(Fid::ROOT, fid, &path)
        .await
        .expect("walk io/input");
    server
        .open(fid, OpenMode::Write)
        .await
        .expect("open io/input");
    server
        .write(fid, 0, b"prefix")
        .await
        .expect("stage valid input");
    assert_eq!(
        server.write(fid, u64::MAX, b"!").await,
        Err(ErrorCode::BadRequest)
    );
    assert_eq!(
        server.write(fid, 0, b"retry").await,
        Err(ErrorCode::BadRequest)
    );
    server.clunk(fid).await.expect("release failed input");
    server.walk(Fid::ROOT, fid, &path).await.unwrap();
    server.open(fid, OpenMode::Write).await.unwrap();
    server.write(fid, 0, b"valid").await.unwrap();
    server.discard(fid).await.unwrap();
    assert_eq!(server.clunk(fid).await, Err(ErrorCode::NotFound));
    server
        .walk(Fid::ROOT, fid, &path)
        .await
        .expect("reuse freed fid");
    assert_eq!(server.stat(fid).await.expect("input stat").length, 0);
    server.open(fid, OpenMode::Write).await.expect("reopen");
    // Invalid UTF-8 triggers ErrorCode::BadRequest inside ensure_tracked_input_payload during clunk().
    server
        .write(fid, 0, &[0xFF, 0xFE])
        .await
        .expect("buffer invalid utf8");
    assert_eq!(server.clunk(fid).await.unwrap_err(), ErrorCode::BadRequest);

    // Reusing the exact same Fid ID MUST succeed because inner.discard(fid) ran despite the error.
    server
        .walk(Fid::ROOT, fid, &path)
        .await
        .expect("inner fid must have been discarded and freed even after validation error");
    server.clunk(fid).await.expect("clean clunk");
}

#[tokio::test]
async fn bootstrap_double_open_per_peer_cap_and_terminal_pruning() {
    let config = RemoteAccessConfig {
        default_lease_ttl: Duration::from_millis(25),
        min_lease_ttl: Duration::from_millis(10),
        max_lease_ttl: Duration::from_secs(60),
        default_user: "alan".to_string(),
    };
    let (_, _, _, _, service) = setup_agent_fixture(config).await;
    let peer_a = peer_with_role("peer-cap-a", PeerRole::Standard);
    let peer_b = peer_with_role("peer-cap-b", PeerRole::Standard);

    let transport_a = InProcessTransport::new(service.bootstrap_server_for_peer(peer_a.clone()));
    let transport_b = InProcessTransport::new(service.bootstrap_server_for_peer(peer_b.clone()));
    let shell_a = Shell::new(transport_a.clone());

    // 1. Opening the same `/new/clone` fid twice returns BadRequest WITHOUT leaking a second bootstrap.
    let clone_fid = Fid::new(100);
    transport_a
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: clone_fid,
            names: vec!["new".into(), "clone".into()],
        })
        .await
        .expect("walk new/clone");
    transport_a
        .call(Request::Open {
            fid: clone_fid,
            mode: OpenMode::Read,
        })
        .await
        .expect("first open");
    let second_open = transport_a
        .call(Request::Open {
            fid: clone_fid,
            mode: OpenMode::Read,
        })
        .await;
    assert_eq!(second_open.unwrap_err(), ErrorCode::BadRequest);
    let Response::Read { data } = transport_a
        .call(Request::Read {
            fid: clone_fid,
            offset: 0,
            count: 64,
        })
        .await
        .expect("read clone id")
    else {
        panic!("expected Read");
    };
    let first_id = String::from_utf8(data).expect("utf8").trim().to_string();
    transport_a
        .call(Request::Clunk { fid: clone_fid })
        .await
        .expect("clunk clone fid");

    let listing_after_double_open = String::from_utf8(shell_a.cat("/new").await.expect("ls /new"))
        .expect("utf8")
        .lines()
        .map(str::to_string)
        .collect::<Vec<_>>();
    assert_eq!(
        listing_after_double_open,
        vec!["clone".to_string(), first_id.clone()],
        "double-opening /new/clone fid must not allocate a leaked bootstrap"
    );

    // 2. Cap pending bootstraps per peer at MAX_PENDING_BOOTSTRAPS_PER_PEER (16).
    let mut pending_ids = vec![first_id];
    for _ in 1..MAX_PENDING_BOOTSTRAPS_PER_PEER {
        let id = String::from_utf8(shell_a.cat("/new/clone").await.expect("alloc bootstrap"))
            .expect("utf8")
            .trim()
            .to_string();
        pending_ids.push(id);
    }
    assert_eq!(
        shell_a.cat("/new/clone").await.unwrap_err(),
        ErrorCode::RateLimited,
        "exceeding MAX_PENDING_BOOTSTRAPS_PER_PEER must fail closed with RateLimited"
    );

    // Peer B has an independent per-peer cap.
    let shell_b = Shell::new(transport_b);
    let peer_b_id = String::from_utf8(
        shell_b
            .cat("/new/clone")
            .await
            .expect("peer B unaffected by peer A cap"),
    )
    .expect("utf8")
    .trim()
    .to_string();
    assert!(!peer_b_id.is_empty());

    // Cancel all peer A pending bootstraps so they become terminal.
    for id in &pending_ids {
        shell_a
            .write(&format!("/new/{id}/ctl"), b"cancel")
            .await
            .expect("cancel pending");
    }

    // 3. Generate > MAX_RETAINED_TERMINAL_ENTRIES terminal bootstraps + leases and verify
    //    `expire_due_leases()` bounds retained terminal counts cleanly.
    let total_cycles = MAX_RETAINED_TERMINAL_ENTRIES + 8;
    for _ in 0..total_cycles {
        let _receipt = bootstrap_lease(&service, &peer_a).await;
    }
    tokio::time::sleep(Duration::from_millis(45)).await;
    let expired_reports = service.expire_due_leases().await;
    assert_eq!(expired_reports.len(), total_cycles);

    {
        let state = service.state.lock().await;
        let terminal_bootstraps = state
            .bootstraps
            .values()
            .filter(|b| b.phase.is_terminal())
            .count();
        let terminal_leases = state
            .leases
            .values()
            .filter(|l| !l.status.is_reattachable())
            .count();
        assert!(
            terminal_bootstraps <= MAX_RETAINED_TERMINAL_ENTRIES,
            "terminal bootstraps exceeded cap: {terminal_bootstraps}"
        );
        assert!(
            terminal_leases <= MAX_RETAINED_TERMINAL_ENTRIES,
            "terminal leases exceeded cap: {terminal_leases}"
        );
    }

    // 4. Pruning after TERMINAL_ENTRY_RETENTION clears all remaining terminal bootstraps/leases.
    {
        let mut state = service.state.lock().await;
        let future = Instant::now() + TERMINAL_ENTRY_RETENTION + Duration::from_secs(1);
        prune_terminal_entries(
            &mut state,
            future,
            TERMINAL_ENTRY_RETENTION,
            MAX_RETAINED_TERMINAL_ENTRIES,
        );
        assert_eq!(
            state
                .bootstraps
                .values()
                .filter(|b| b.phase.is_terminal())
                .count(),
            0
        );
        assert_eq!(
            state
                .leases
                .values()
                .filter(|l| !l.status.is_reattachable())
                .count(),
            0
        );
    }
}

#[tokio::test]
async fn discarded_or_revoked_proc_write_drops_the_inner_document() {
    let (procfs, _, _, pid, service) = setup_agent_fixture(RemoteAccessConfig::default()).await;
    let (revoked, rx) = tokio::sync::watch::channel(false);
    let inner = Arc::new(procfs);
    let server = super::file_server::RemoteBootstrapFileServer::for_lease_proc(
        service,
        inner.clone(),
        pid,
        rx,
    );
    let path = [pid.as_u64().to_string(), "io".into(), "input".into()];
    let fid = Fid::fresh();
    for revoke in [false, true] {
        server.walk(Fid::ROOT, fid, &path).await.unwrap();
        server.open(fid, OpenMode::Write).await.unwrap();
        server.write(fid, 0, b"valid").await.unwrap();
        if revoke {
            revoked.send(true).unwrap();
            assert_eq!(server.clunk(fid).await, Err(ErrorCode::NoAccess));
        } else {
            server.discard(fid).await.unwrap();
        }
        assert_eq!(inner.clunk(fid).await, Err(ErrorCode::NotFound));
        inner.walk(Fid::ROOT, fid, &path).await.unwrap();
        assert_eq!(inner.stat(fid).await.unwrap().length, 0);
        inner.clunk(fid).await.unwrap();
    }
}
