//! Behavior-driven end-to-end tests for Plan 9-style bidirectional peer mounting
//! (ADR-0028 D12 & ADR-0072 M4):
//!
//! 1. Directional `/mnt/peer/<alias>` import: Peer A mounts Peer B at `/mnt/peer/studio`
//!    (both canonical host scope and `--target-pid` Process scope); Peer A reads Peer B's
//!    tree while Peer B gains zero visibility into Peer A.
//! 2. Explicit, revocable reverse export (`/mnt/term/<name>`): Peer A attaches to Peer B
//!    with `:ro` and `:rw` directory exports; Peer B's remote lease lineage reads both,
//!    writes fail closed on `:ro` and succeed on `:rw`, while `/agent/root` and unrelated
//!    local Processes on Peer B cannot see `/mnt/term/<name>`.
//! 3. Immediate cleanup: closing a reverse-export stream, detaching the lease, or revoking
//!    Peer A immediately unmounts `/mnt/term/<name>` (and revocation terminates the lineage).

use std::time::Duration;

use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry};
use alan_ap::{Fid, FileServer, InProcessTransport, OpenMode};
use alan_kernel::{MountFs, Pid, Status};
use alan_llm::MockLlmProvider;
use alan_os_host::remote_iroh::{
    IrohRelayConfig, IrohRemoteClient, IrohTransportConfig, RemoteHostStore, RemoteLeaseStatus,
    ReverseExportAccess,
};
use alan_os_host::{
    AlanOsHost, HostBootConfig, HostCommandPlane, HostEndpointPaths, LocalAttachment,
    MountPeerRequest,
};
use alan_shell::Shell;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn directional_peer_mount_reads_remote_tree_without_exposing_local_host() {
    let peer_a_runtime = tempfile::tempdir_in("/tmp").expect("peer A runtime");
    let peer_b_runtime = tempfile::tempdir_in("/tmp").expect("peer B runtime");
    let peer_a_store_dir = tempfile::tempdir_in("/tmp").expect("peer A store");
    let peer_b_store_dir = tempfile::tempdir_in("/tmp").expect("peer B store");

    let peer_a_paths =
        HostEndpointPaths::from_endpoint_dir(&peer_a_runtime.path().join("run")).expect("A paths");
    let peer_b_paths =
        HostEndpointPaths::from_endpoint_dir(&peer_b_runtime.path().join("run")).expect("B paths");
    let peer_a_store =
        RemoteHostStore::from_root(peer_a_store_dir.path().join("remote")).expect("A store");
    let peer_b_store =
        RemoteHostStore::from_root(peer_b_store_dir.path().join("remote")).expect("B store");

    // Boot Peer B with Remote Reachability enabled.
    let mut peer_b = AlanOsHost::boot(
        HostBootConfig::ephemeral(
            AgentProcessConfig::default(),
            LlmClient::new(MockLlmProvider::new()),
            ToolRegistry::new(),
        ),
        peer_b_paths.clone(),
    )
    .await
    .expect("boot Peer B");
    peer_b
        .enable_remote_reachability(
            peer_b_store.clone(),
            IrohTransportConfig {
                relay: IrohRelayConfig::Disabled,
                host_label: "studio-b".to_string(),
                prevent_idle_sleep_on_ac: false,
            },
        )
        .await
        .expect("enable remote reachability on Peer B");

    // Boot Peer A without enabling inbound Remote Reachability (outbound client config only).
    let mut peer_a = AlanOsHost::boot(
        HostBootConfig::ephemeral(
            AgentProcessConfig::default(),
            LlmClient::new(MockLlmProvider::new()),
            ToolRegistry::new(),
        ),
        peer_a_paths.clone(),
    )
    .await
    .expect("boot Peer A");
    peer_a.set_remote_client_config(peer_a_store.clone(), IrohRelayConfig::Disabled);
    let peer_a_root_pid = peer_a.root_pid().as_u64();

    let shutdown = CancellationToken::new();
    let b_task = tokio::spawn({
        let token = shutdown.clone();
        async move { peer_b.serve_until(token.cancelled_owned()).await }
    });
    let a_task = tokio::spawn({
        let token = shutdown.clone();
        async move { peer_a.serve_until(token.cancelled_owned()).await }
    });

    // Pair Peer A with Peer B.
    let b_cmd = HostCommandPlane::new(peer_b_paths.clone());
    let token = b_cmd
        .issue_remote_pair_token(60, Some("studio-b".to_string()))
        .await
        .expect("issue pairing token on Peer B");
    assert!(
        !token.direct_addrs.is_empty()
            && token
                .direct_addrs
                .iter()
                .all(|raw| raw.starts_with("127.0.0.1:")),
        "IrohRelayConfig::Disabled must bind strictly to 127.0.0.1 (got {:?})",
        token.direct_addrs
    );
    IrohRemoteClient::pair_with_token(
        &peer_a_store,
        &token,
        "laptop-a",
        IrohRelayConfig::Disabled,
        Duration::from_secs(5),
    )
    .await
    .expect("pair Peer A with Peer B");

    // Peer A mounts Peer B at `/mnt/peer/studio` in canonical host scope.
    let a_cmd = HostCommandPlane::new(peer_a_paths.clone());
    let mounted = a_cmd
        .mount_peer(MountPeerRequest {
            peer: "studio-b".to_string(),
            alias: Some("studio".to_string()),
            target_pid: None,
            relays: Vec::new(),
            relay_only: false,
        })
        .await
        .expect("mount Peer B at /mnt/peer/studio");
    assert_eq!(mounted.alias, "studio");
    assert_eq!(mounted.mount_path, "/mnt/peer/studio");
    assert_eq!(mounted.device_label, "studio-b");
    assert_eq!(mounted.target_pid, None);

    let listed = a_cmd.list_peer_mounts().await.expect("list peer mounts");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].mount_path, "/mnt/peer/studio");

    // Local attachment on Peer A reads Peer B's exported tree under `/mnt/peer/studio`.
    let a_local = LocalAttachment::new(peer_a_paths.clone())
        .connect()
        .await
        .expect("local attach on Peer A");
    let a_shell = Shell::new(a_local.root.clone());
    let remote_label = String::from_utf8(
        a_shell
            .cat("/mnt/peer/studio/mnt/remote/device_label")
            .await
            .expect("read Peer B remote provenance through /mnt/peer/studio"),
    )
    .expect("utf8");
    assert_eq!(remote_label.trim(), "laptop-a");
    assert!(
        !a_shell
            .ls("/mnt/peer/studio/agent/root")
            .await
            .expect("ls Peer B /agent/root through /mnt/peer/studio")
            .is_empty()
    );

    // Strict directionality: Peer B has zero visibility into Peer A (no /mnt/term, no /mnt/peer).
    let b_local = LocalAttachment::new(peer_b_paths.clone())
        .connect()
        .await
        .expect("local attach on Peer B");
    let b_shell = Shell::new(b_local.root.clone());
    assert!(
        b_shell.ls("/mnt/peer").await.is_err(),
        "Peer B must not see Peer A mounted under /mnt/peer"
    );
    assert!(
        b_shell.ls("/mnt/term").await.is_err(),
        "Peer B must not see any implicit /mnt/term from directional mount"
    );
    assert!(
        a_shell.ls("/mnt/peer/studio/mnt/term").await.is_err(),
        "Peer B's remote entry lineage must have no /mnt/term during directional mount"
    );

    // Overlapping alias collision between host scope and Root Agent PID scope must be rejected.
    let collision = a_cmd
        .mount_peer(MountPeerRequest {
            peer: "studio-b".to_string(),
            alias: Some("studio".to_string()),
            target_pid: Some(peer_a_root_pid),
            relays: Vec::new(),
            relay_only: false,
        })
        .await;
    assert!(
        collision.is_err(),
        "mounting same alias `studio` on root_pid while host-scoped `studio` is active must fail"
    );

    // Targeted Process mount (`--target-pid`) with distinct alias works independently and unmounts cleanly.
    let scoped = a_cmd
        .mount_peer(MountPeerRequest {
            peer: "studio-b".to_string(),
            alias: Some("studio-scoped".to_string()),
            target_pid: Some(peer_a_root_pid),
            relays: Vec::new(),
            relay_only: false,
        })
        .await
        .expect("targeted Process mount");
    assert_eq!(scoped.target_pid, Some(peer_a_root_pid));
    assert_eq!(a_cmd.list_peer_mounts().await.expect("list").len(), 2);

    // Unmount targeted mount explicitly, then revoke Peer B on Peer A (outbound-only host)
    // and verify the remaining host-scoped `/mnt/peer/studio` mount is immediately torn down.
    a_cmd
        .unmount_peer("studio-scoped", Some(peer_a_root_pid))
        .await
        .expect("unmount targeted peer mount");
    assert_eq!(a_cmd.list_peer_mounts().await.expect("list").len(), 1);
    a_cmd
        .revoke_remote_peer("studio-b")
        .await
        .expect("revoke studio-b on outbound-only Peer A");
    assert!(
        a_cmd.list_peer_mounts().await.expect("list").is_empty(),
        "revoking Peer B on Peer A must remove active /mnt/peer/* mounts"
    );
    assert!(
        a_shell.ls("/mnt/peer/studio/agent/root").await.is_err(),
        "revoking Peer B must disconnect and unmount /mnt/peer/studio for existing attachments"
    );
    assert!(
        a_cmd
            .mount_peer(MountPeerRequest {
                peer: "studio-b".to_string(),
                alias: Some("studio".to_string()),
                target_pid: None,
                relays: Vec::new(),
                relay_only: false,
            })
            .await
            .is_err(),
        "revoking Peer B on outbound-only Peer A must also remove it from Host Store allowlist"
    );

    let a_local_after = LocalAttachment::new(peer_a_paths.clone())
        .connect()
        .await
        .expect("local attach after unmount");
    assert!(
        Shell::new(a_local_after.root)
            .ls("/mnt/peer/studio")
            .await
            .is_err(),
        "/mnt/peer/studio must be gone after unmount"
    );

    shutdown.cancel();
    a_task.await.expect("join A").expect("A shutdown");
    b_task.await.expect("join B").expect("B shutdown");
}

#[tokio::test]
async fn reverse_export_enforces_ro_rw_isolation_and_immediate_cleanup_on_close_detach_and_revoke()
{
    let runtime_dir = tempfile::tempdir_in("/tmp").expect("runtime tempdir");
    let host_store_dir = tempfile::tempdir_in("/tmp").expect("host store tempdir");
    let client_store_dir = tempfile::tempdir_in("/tmp").expect("client store tempdir");
    let docs_dir = tempfile::tempdir_in("/tmp").expect("docs tempdir");
    let scratch_dir = tempfile::tempdir_in("/tmp").expect("scratch tempdir");

    std::fs::write(docs_dir.path().join("readme.txt"), b"read-only-content\n")
        .expect("seed docs/readme.txt");
    std::fs::write(scratch_dir.path().join("note.txt"), b"initial-note\n")
        .expect("seed scratch/note.txt");

    let paths =
        HostEndpointPaths::from_endpoint_dir(&runtime_dir.path().join("run")).expect("paths");
    let host_store =
        RemoteHostStore::from_root(host_store_dir.path().join("remote")).expect("host store");
    let client_store =
        RemoteHostStore::from_root(client_store_dir.path().join("remote")).expect("client store");

    let mut host = AlanOsHost::boot(
        HostBootConfig::ephemeral(
            AgentProcessConfig::default(),
            LlmClient::new(MockLlmProvider::new()),
            ToolRegistry::new(),
        ),
        paths.clone(),
    )
    .await
    .expect("boot Peer B");
    host.enable_remote_reachability(
        host_store.clone(),
        IrohTransportConfig {
            relay: IrohRelayConfig::Disabled,
            host_label: "peer-b".to_string(),
            prevent_idle_sleep_on_ac: false,
        },
    )
    .await
    .expect("enable remote reachability");

    let remote_service = host
        .remote_access_service()
        .expect("RemoteAccessService active");
    let procfs = remote_service.procfs();

    let shutdown = CancellationToken::new();
    let server_task = tokio::spawn({
        let token = shutdown.clone();
        async move { host.serve_until(token.cancelled_owned()).await }
    });

    // Pair Peer A with Peer B.
    let cmd = HostCommandPlane::new(paths.clone());
    let token = cmd
        .issue_remote_pair_token(60, Some("peer-b".to_string()))
        .await
        .expect("issue token");
    IrohRemoteClient::pair_with_token(
        &client_store,
        &token,
        "peer-a",
        IrohRelayConfig::Disabled,
        Duration::from_secs(5),
    )
    .await
    .expect("pair");

    std::fs::write(docs_dir.path().join(".env"), b"fixture").unwrap();
    std::fs::write(docs_dir.path().join(".env.example"), b"example").unwrap();
    std::fs::create_dir(scratch_dir.path().join(".git")).unwrap();
    std::fs::write(scratch_dir.path().join(".git/config"), b"original").unwrap();

    // 1. Attach Peer A -> Peer B and explicitly export `:ro` and `:rw` directories.
    let attached = IrohRemoteClient::connect_peer(
        &client_store,
        "peer-b",
        IrohRelayConfig::Disabled,
        None,
        Duration::from_secs(5),
    )
    .await
    .expect("attach Peer A -> Peer B");
    let entry_pid = Pid::new(attached.entry_pid);
    let lease_id = attached.lease_id.clone();

    let docs_handle = attached
        .export_dir("docs", docs_dir.path(), ReverseExportAccess::ReadOnly)
        .await
        .expect("reverse-export docs:ro");
    let _scratch_handle = attached
        .export_dir(
            "scratch",
            scratch_dir.path(),
            ReverseExportAccess::ReadWrite,
        )
        .await
        .expect("reverse-export scratch:rw");

    // Peer B's remote lease lineage observes both `/mnt/term/docs` and `/mnt/term/scratch`.
    let remote_shell = Shell::new(attached.root.clone());
    let lease_ns = procfs
        .live_namespace(entry_pid)
        .await
        .expect("remote entry Process has live namespace");
    let lease_shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(lease_ns.clone()),
    )));

    assert_eq!(
        lease_shell
            .cat("/mnt/term/docs/readme.txt")
            .await
            .expect("read /mnt/term/docs/readme.txt"),
        b"read-only-content\n"
    );
    assert_eq!(
        lease_shell
            .cat("/mnt/term/scratch/note.txt")
            .await
            .expect("read /mnt/term/scratch/note.txt"),
        b"initial-note\n"
    );

    assert_eq!(
        lease_shell.cat("/mnt/term/docs/.env").await,
        Err(alan_ap::ErrorCode::SecretRedacted)
    );
    assert_eq!(
        lease_shell
            .cat("/mnt/term/docs/.env.example")
            .await
            .unwrap(),
        b"example"
    );
    assert!(
        lease_shell
            .write("/mnt/term/scratch/.git/config", b"changed")
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read(scratch_dir.path().join(".git/config")).unwrap(),
        b"original"
    );

    // `:ro` rejects writes fail-closed and leaves Peer A's file unchanged.
    assert!(
        lease_shell
            .write("/mnt/term/docs/readme.txt", b"mutated")
            .await
            .is_err(),
        ":ro reverse export must reject writes fail-closed"
    );
    assert_eq!(
        std::fs::read(docs_dir.path().join("readme.txt")).expect("read local docs"),
        b"read-only-content\n"
    );

    // `:rw` allows writes and persists them on Peer A's local directory.
    remote_shell
        .write("/mnt/term/scratch/note.txt", b"updated-from-peer-b\n")
        .await
        .expect(":rw reverse export must permit writes");
    assert_eq!(
        std::fs::read(scratch_dir.path().join("note.txt")).expect("read local scratch"),
        b"updated-from-peer-b\n"
    );

    // Replacing a `:rw` export with `:ro` must close the old imported stream so
    // even a previously resolved fid/snapshot cannot continue writing through it.
    let stale_mount_fs = MountFs::from_live_namespace(lease_ns.clone());
    let stale_fid = Fid::new(42);
    let path_segments: Vec<String> = ["mnt", "term", "scratch", "note.txt"]
        .into_iter()
        .map(String::from)
        .collect();
    stale_mount_fs
        .walk(Fid::ROOT, stale_fid, &path_segments)
        .await
        .expect("walk stale fid on /mnt/term/scratch/note.txt");
    stale_mount_fs
        .open(stale_fid, OpenMode::Write)
        .await
        .expect("open stale fid for write before replacement");
    let _scratch_ro_replacement = attached
        .export_dir("scratch", scratch_dir.path(), ReverseExportAccess::ReadOnly)
        .await
        .expect("replace scratch:rw with scratch:ro");
    let mut stale_write_closed = false;
    for _ in 0..40 {
        if stale_mount_fs
            .write(stale_fid, 0, b"stale-write-after-replace")
            .await
            .is_err()
        {
            stale_write_closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        stale_write_closed,
        "replacing reverse export must close the old imported stream for existing fids"
    );
    assert_eq!(
        std::fs::read(scratch_dir.path().join("note.txt"))
            .expect("read local scratch after replace"),
        b"updated-from-peer-b\n"
    );
    let _ = stale_mount_fs.clunk(stale_fid).await;

    // Unrelated local Processes and `/agent/root` on Peer B cannot see `/mnt/term/*`.
    let local_attach = LocalAttachment::new(paths.clone())
        .connect()
        .await
        .expect("local attach on Peer B");
    let local_shell = Shell::new(local_attach.root);
    assert!(
        local_shell.cat("/mnt/term/docs/readme.txt").await.is_err(),
        "local clients on Peer B must not see /mnt/term/docs"
    );
    assert!(
        local_shell.cat("/mnt/term/scratch/note.txt").await.is_err(),
        "local clients on Peer B must not see /mnt/term/scratch"
    );

    // 2. Closing the `docs` export stream immediately unmounts `/mnt/term/docs` while keeping `scratch`.
    docs_handle.close().await;
    let mut docs_unmounted = false;
    for _ in 0..40 {
        if lease_shell.cat("/mnt/term/docs/readme.txt").await.is_err() {
            docs_unmounted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        docs_unmounted,
        "closing reverse-export stream must immediately unmount /mnt/term/docs"
    );
    assert_eq!(
        lease_shell
            .cat("/mnt/term/scratch/note.txt")
            .await
            .expect("scratch still mounted"),
        b"updated-from-peer-b\n"
    );

    // 3. Detaching the lease immediately unmounts remaining `/mnt/term/scratch`.
    attached.disconnect().await;
    let mut observed_detached = false;
    for _ in 0..40 {
        if remote_service
            .list_leases()
            .await
            .iter()
            .any(|l| l.lease_id == lease_id && l.status == RemoteLeaseStatus::Detached)
        {
            observed_detached = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(observed_detached, "lease must transition to Detached");
    assert!(
        lease_shell.cat("/mnt/term/scratch/note.txt").await.is_err(),
        "detaching the lease must immediately unmount /mnt/term/scratch"
    );

    // 4. Reattach, open a fresh `/mnt/term/live` export, then revoke Peer A -> immediate unmount + lineage termination.
    let reattached = IrohRemoteClient::connect_peer(
        &client_store,
        "peer-b",
        IrohRelayConfig::Disabled,
        Some(&lease_id),
        Duration::from_secs(5),
    )
    .await
    .expect("reattach lease");
    let _live_handle = reattached
        .export_dir("live", docs_dir.path(), ReverseExportAccess::ReadOnly)
        .await
        .expect("export /mnt/term/live");
    assert_eq!(
        lease_shell
            .cat("/mnt/term/live/readme.txt")
            .await
            .expect("read /mnt/term/live/readme.txt"),
        b"read-only-content\n"
    );

    let report = cmd
        .revoke_remote_peer("peer-a")
        .await
        .expect("revoke peer-a")
        .expect("revocation report");
    assert!(report.terminated_pids.contains(&entry_pid));
    assert!(
        matches!(
            procfs.try_observe_process_lifecycle(entry_pid),
            Some((Status::Exited, _))
        ),
        "revoking Peer A must terminate the remote entry Process"
    );
    assert!(
        lease_shell.cat("/mnt/term/live/readme.txt").await.is_err(),
        "revoking Peer A must immediately unmount /mnt/term/live"
    );

    shutdown.cancel();
    server_task.await.expect("join host").expect("host exit");
}
