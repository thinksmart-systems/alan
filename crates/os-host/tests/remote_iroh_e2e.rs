//! End-to-end integration test verifying a live `AlanOsHost` with real
//! `alan_service_manager::RemoteAccessService` (`/srv/remote-access`) wired 1:1
//! behind the pure-Rust Iroh QUIC byte transport (`alan/pair/1` + `alan/ap/1`):
//!
//! pair -> `new/clone` -> `handoff` -> `/mnt/remote` -> transport drop ->
//! `leases/` reattach without replay -> `revoke_peer` kills transitive lineage
//! and drops the active QUIC connection.

use std::collections::BTreeMap;
use std::time::Duration;

use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry};
use alan_ap::{Fid, FileServer, OpenMode};
use alan_kernel::{
    Credentials, ExecNamespaceManifest, ExecSpec, LiveNamespace, Namespace, Pid, ProcFs, Status,
};
use alan_llm::MockLlmProvider;
use alan_os_host::remote_iroh::{
    IrohRelayConfig, IrohRemoteClient, IrohTransportConfig, RemoteHostStore, RemoteLeaseStatus,
};
use alan_os_host::{
    AlanOsHost, HostBootConfig, HostCommandPlane, HostEndpointPaths, LocalAttachment,
};
use alan_shell::Shell;
use anyhow::Result;
use tokio_util::sync::CancellationToken;

async fn spawn_descendant(procfs: &ProcFs, parent: Pid, executable: &str) -> Result<Pid> {
    let namespace = LiveNamespace::new(Namespace::new());
    let spawner =
        procfs.for_live_spawner(Some(parent), namespace.clone(), Credentials::user("alan"));
    let (snapshot, generation) = namespace.snapshot_with_generation();
    let fid = Fid::fresh();
    spawner.walk(Fid::ROOT, fid, &["clone".to_string()]).await?;
    spawner.open(fid, OpenMode::ReadWrite).await?;
    let pid: u64 = String::from_utf8(spawner.read(fid, 0, 64).await?)?
        .trim()
        .parse()?;
    let exec = ExecSpec {
        executable: executable.to_string(),
        args: Vec::new(),
        namespace: ExecNamespaceManifest::from_snapshot(&snapshot, generation),
        descriptors: BTreeMap::new(),
        link_parent: false,
    };
    spawner.write(fid, 0, &serde_json::to_vec(&exec)?).await?;
    spawner.clunk(fid).await?;
    Ok(Pid::new(pid))
}

#[tokio::test]
async fn live_host_iroh_remote_access_full_lifecycle_and_transitive_revocation() {
    let runtime_dir = tempfile::tempdir_in("/tmp").expect("runtime tempdir");
    let host_store_dir = tempfile::tempdir_in("/tmp").expect("host store tempdir");
    let client_store_dir = tempfile::tempdir_in("/tmp").expect("client store tempdir");

    let paths = HostEndpointPaths::from_endpoint_dir(&runtime_dir.path().join("run"))
        .expect("endpoint paths");
    let host_store =
        RemoteHostStore::from_root(host_store_dir.path().join("remote")).expect("host store");
    let client_store =
        RemoteHostStore::from_root(client_store_dir.path().join("remote")).expect("client store");

    let config = HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    let mut host = AlanOsHost::boot(config, paths.clone())
        .await
        .expect("boot AlanOsHost");
    assert!(
        host.remote_access_service().is_none(),
        "RemoteAccessService must stay opt-in until enable_remote_reachability"
    );

    let info = host
        .enable_remote_reachability(
            host_store.clone(),
            IrohTransportConfig {
                relay: IrohRelayConfig::Disabled,
                host_label: "studio-host".to_string(),
                prevent_idle_sleep_on_ac: false,
            },
        )
        .await
        .expect("enable remote reachability backed by real RemoteAccessService");
    assert!(!info.node_id.is_empty());

    let original_boot = host.status().boot_id.to_string();
    let remote_service = host
        .remote_access_service()
        .expect("real RemoteAccessService must be active after enable_remote_reachability");
    let procfs = remote_service.procfs();

    let shutdown = CancellationToken::new();
    let shutdown_req = shutdown.clone();
    let server_task =
        tokio::spawn(async move { host.serve_until(shutdown_req.cancelled_owned()).await });

    // 1. Pair client with live host using single-use token over alan/pair/1.
    let command_plane = HostCommandPlane::new(paths.clone());
    let token = command_plane
        .issue_remote_pair_token(60, Some("studio-host".to_string()))
        .await
        .expect("issue pairing token");
    assert_eq!(token.host_node_id, info.node_id);

    let paired = IrohRemoteClient::pair_with_token(
        &client_store,
        &token,
        "travel-air",
        IrohRelayConfig::Disabled,
        Duration::from_secs(5),
    )
    .await
    .expect("pair client with host");
    assert_eq!(paired.device_label, "studio-host");

    // 2. Attach over alan/ap/1 -> /srv/remote-access new/clone -> request -> handoff -> attach.
    let attached = IrohRemoteClient::connect_peer(
        &client_store,
        "studio-host",
        IrohRelayConfig::Disabled,
        None,
        Duration::from_secs(5),
    )
    .await
    .expect("fresh remote attach over Iroh QUIC");
    let entry_pid = Pid::new(attached.entry_pid);
    let lease_id = attached.lease_id.clone();
    assert_eq!(
        procfs.try_observe_process_lifecycle(entry_pid),
        Some((Status::Running, None)),
        "Remote Entry Process must be live in kernel ProcFs"
    );

    // 3. Verify lineage-local /mnt/remote provenance over live Iroh aP namespace.
    let remote_shell = Shell::new(attached.root.clone());
    let expected_client_id = client_store.node_id().expect("client node id").to_string();
    assert_eq!(
        String::from_utf8(
            remote_shell
                .cat("/mnt/remote/peer_id")
                .await
                .expect("peer_id")
        )
        .expect("utf8")
        .trim(),
        expected_client_id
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
        "travel-air"
    );
    assert_eq!(
        String::from_utf8(
            remote_shell
                .cat("/mnt/remote/lease_id")
                .await
                .expect("lease_id")
        )
        .expect("utf8")
        .trim(),
        lease_id
    );
    let root_entries = remote_shell
        .ls("/agent/root")
        .await
        .expect("ls /agent/root over remote namespace");
    assert!(!root_entries.is_empty());

    // Use the same independent identity reads as the mobile client. A reattached
    // transport must resolve the live Process again before showing a verdict.
    async fn observe(shell: &Shell, expected_boot: &str) -> String {
        let boot =
            String::from_utf8(shell.cat("/proc/host/boot_id").await.expect("remote boot")).unwrap();
        assert_eq!(boot.trim(), expected_boot);
        let pid = String::from_utf8(
            shell
                .cat("/mnt/service-manager/units/root-agent/pid")
                .await
                .expect("root PID"),
        )
        .unwrap();
        let agent = format!("/agent/{}", pid.trim());
        let bytes = shell
            .cat(&format!("{agent}/machine/ui/continuity"))
            .await
            .expect("remote observation");
        let observation =
            alan_agent_protocol::continuity::Observation::parse(&bytes, boot.trim(), &agent)
                .expect("same Host and Process");
        assert!(observation.summary(false, None)[4].contains("Reconnect"));
        agent
    }
    let observed_agent = observe(&remote_shell, &original_boot).await;

    // Remote entry /proc must preserve live AgentRuntimeService + ToolProcessRunner (not None, None).
    let runner_probe = remote_shell
        .run("/bin/alan-agent", &[])
        .await
        .expect("probe /bin/alan-agent runner in remote namespace");
    let runner_probe_out = String::from_utf8_lossy(&runner_probe.output);
    assert!(
        !runner_probe_out.contains("Agent Runtime Service is unavailable"),
        "remote entry namespace must preserve live AgentRuntimeService runner: {runner_probe_out}"
    );

    // Local host attachment must NOT see remote lineage's /mnt/remote.
    let local_attach = LocalAttachment::new(paths.clone())
        .connect()
        .await
        .expect("local host attach");
    assert!(
        Shell::new(local_attach.root.clone())
            .cat("/mnt/remote/peer_id")
            .await
            .is_err(),
        "/mnt/remote must be lineage-local and absent from local clients"
    );

    // 4. Spawn transitive child + grandchild (link_parent: false) under the Remote Entry Process.
    let child_pid = spawn_descendant(&procfs, entry_pid, "/bin/remote-worker")
        .await
        .expect("spawn child");
    let grandchild_pid = spawn_descendant(&procfs, child_pid, "/bin/remote-subworker")
        .await
        .expect("spawn grandchild");
    assert_eq!(
        procfs.try_observe_process_lifecycle(child_pid),
        Some((Status::Running, None))
    );
    assert_eq!(
        procfs.try_observe_process_lifecycle(grandchild_pid),
        Some((Status::Running, None))
    );

    // A valid process input frame must stay private until an explicit clunk.
    // Exercise the real Iroh connection, including the lease's forwarding view.
    let input = format!("/proc/{}/io/input", child_pid.as_u64());
    let names = input[1..].split('/').map(str::to_owned).collect::<Vec<_>>();
    let (owner, _) = alan_ap::OwnedFid::walk(&attached.root, &names)
        .await
        .unwrap();
    owner.write_document(OpenMode::Write, b"ok").await.unwrap();
    let committed = remote_shell.stat(&input).await.unwrap().length;
    assert_eq!(committed, 4); // "2\nok"
    let pending = Fid::fresh();
    for op in [
        alan_ap::Request::Walk {
            fid: Fid::ROOT,
            newfid: pending,
            names,
        },
        alan_ap::Request::Open {
            fid: pending,
            mode: OpenMode::Write,
        },
        alan_ap::Request::Write {
            fid: pending,
            offset: 0,
            data: b"valid".to_vec(),
        },
    ] {
        attached.root.call(op).await.unwrap();
    }
    assert_eq!(remote_shell.stat(&input).await.unwrap().length, committed);

    // 5. Drop Iroh QUIC transport without revoking -> lease transitions to Detached, lineage survives.
    attached.disconnect().await;
    let mut observed_detached = false;
    for _ in 0..40 {
        let leases = remote_service.list_leases().await;
        if leases
            .iter()
            .any(|l| l.lease_id == lease_id && l.status == RemoteLeaseStatus::Detached)
        {
            observed_detached = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        observed_detached,
        "transport drop must mark the Remote Attachment Lease Detached without killing it"
    );
    for pid in [entry_pid, child_pid, grandchild_pid] {
        assert_eq!(
            procfs.try_observe_process_lifecycle(pid),
            Some((Status::Running, None)),
            "process {} must survive transport drop while lease is valid",
            pid.as_u64()
        );
    }

    // 6. Reattach via leases/ without re-driving / spawning a second Remote Entry Process.
    let reattached = IrohRemoteClient::connect_peer(
        &client_store,
        "studio-host",
        IrohRelayConfig::Disabled,
        Some(&lease_id),
        Duration::from_secs(5),
    )
    .await
    .expect("reattach existing lease after transport drop");
    assert_eq!(reattached.entry_pid, entry_pid.as_u64());
    assert_eq!(reattached.lease_id, lease_id);
    assert_eq!(
        remote_service.list_leases().await.len(),
        1,
        "lease reattachment must not allocate a second lease or replay bootstrap"
    );
    let reattached_shell = Shell::new(reattached.root.clone());
    assert_eq!(
        reattached_shell.stat(&input).await.unwrap().length,
        committed
    );
    let (owner, _) = alan_ap::OwnedFid::walk(
        &reattached.root,
        &input[1..].split('/').map(str::to_owned).collect::<Vec<_>>(),
    )
    .await
    .unwrap();
    owner
        .write_document(OpenMode::WriteExclusive, b"more")
        .await
        .unwrap();
    assert_eq!(
        reattached_shell.stat(&input).await.unwrap().length,
        committed + 6
    );
    assert_eq!(
        String::from_utf8(
            reattached_shell
                .cat("/mnt/remote/lease_id")
                .await
                .expect("lease_id after reattach")
        )
        .expect("utf8")
        .trim(),
        lease_id
    );

    assert_eq!(
        observe(&reattached_shell, &original_boot).await,
        observed_agent
    );

    // 7. Revoke peer -> removes allowlist, drops active QUIC stream, kills entire transitive lineage.
    let report = command_plane
        .revoke_remote_peer("travel-air")
        .await
        .expect("revoke remote peer via HostCommandPlane")
        .expect("revocation report present");
    assert_eq!(report.revoked_leases, vec![lease_id]);
    assert!(
        report.terminated_pids.contains(&entry_pid),
        "entry_pid must be terminated on revoke: {:?}",
        report.terminated_pids
    );
    assert!(
        report.terminated_pids.contains(&child_pid),
        "child_pid must be terminated on revoke: {:?}",
        report.terminated_pids
    );
    assert!(
        report.terminated_pids.contains(&grandchild_pid),
        "grandchild_pid must be terminated on revoke: {:?}",
        report.terminated_pids
    );
    assert!(host_store.list_peers().expect("list peers").is_empty());

    for pid in [entry_pid, child_pid, grandchild_pid] {
        assert!(
            matches!(
                procfs.try_observe_process_lifecycle(pid),
                Some((Status::Exited, _))
            ),
            "process {} must be Exited after peer revocation",
            pid.as_u64()
        );
    }

    // Active QUIC aP stream must fail immediately after revocation.
    let post_revoke = tokio::time::timeout(
        Duration::from_secs(2),
        reattached_shell.cat("/mnt/remote/peer_id"),
    )
    .await;
    assert!(
        matches!(post_revoke, Ok(Err(_)) | Err(_)),
        "active QUIC aP stream must drop immediately after revocation"
    );

    let evidence = format!("{observed_agent}/machine/ui/continuity");
    assert!(!matches!(
        tokio::time::timeout(Duration::from_secs(2), reattached_shell.cat(&evidence)).await,
        Ok(Ok(_))
    ));

    // Subsequent reconnect attempt from revoked peer must fail closed.
    assert!(
        IrohRemoteClient::connect_peer(
            &client_store,
            "studio-host",
            IrohRelayConfig::Disabled,
            None,
            Duration::from_secs(3),
        )
        .await
        .is_err(),
        "revoked peer reconnect must fail closed"
    );

    shutdown.cancel();
    server_task
        .await
        .expect("join host server task")
        .expect("host shutdown");
}
