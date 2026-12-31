//! Behavior-driven integration tests for M1 single-instance `alan9` Host:
//! - Canonical direct-root endpoint layout & single-owner `host.lock` enforcement
//! - Stale-socket / stale-`host.json` recovery and symlink refusal
//! - Per-Workstream Agent Process isolation (zero cross-Workstream or `/agent/root` mount leakage)

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use alan_agent_engine::tools::{ToolExecutionAuthority, ToolExecutionBinding};
use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry, TrustPosture};
use alan_llm::MockLlmProvider;
use alan_os_host::{
    AlanOsHost, HostAlreadyRunning, HostBootConfig, HostCommandPlane, HostEndpointPaths,
    HostMountAccess, HostOwnerKind, HostReadiness, LocalAttachment, OpenSessionRequest,
    SessionMountSpec,
};
use alan_shell::Shell;
use tokio::net::UnixListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn ephemeral_config(owner_kind: HostOwnerKind) -> HostBootConfig {
    HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .with_owner_kind(owner_kind)
}

#[tokio::test]
async fn single_owner_flock_enforces_one_live_host_per_canonical_endpoint() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let endpoint_root = dir.path().join("run");
    let paths = HostEndpointPaths::from_endpoint_dir(&endpoint_root).unwrap();

    // Offline endpoint reports None without creating host.lock.
    assert_eq!(paths.probe_live_host().unwrap(), None);
    assert!(!paths.lock.exists());

    let host = AlanOsHost::boot(ephemeral_config(HostOwnerKind::DesktopApp), paths.clone())
        .await
        .unwrap();
    let live_status = host.status().clone();
    assert_eq!(live_status.owner_kind, HostOwnerKind::DesktopApp);
    assert_eq!(live_status.readiness, HostReadiness::Ready);
    assert_eq!(live_status.socket, endpoint_root.join("namespace.ap.sock"));
    assert_eq!(paths.probe_live_host().unwrap(), Some(live_status.clone()));

    let shutdown = CancellationToken::new();
    let shutdown_req = shutdown.clone();
    let server =
        tokio::spawn(async move { host.serve_until(shutdown_req.cancelled_owned()).await });

    // A second boot targeting the same endpoint fails with HostAlreadyRunning.
    let err = AlanOsHost::boot(ephemeral_config(HostOwnerKind::Cli), paths.clone())
        .await
        .err()
        .expect("second host boot must be rejected by host.lock");
    assert!(
        err.downcast_ref::<HostAlreadyRunning>().is_some(),
        "expected HostAlreadyRunning, got: {err:?}"
    );

    // Non-owning client attachment succeeds against the live canonical endpoint.
    let attachment = LocalAttachment::new(paths.clone()).connect().await.unwrap();
    assert_eq!(attachment.boot_id, live_status.boot_id);
    assert_eq!(attachment.status.owner_kind, HostOwnerKind::DesktopApp);
    drop(attachment);

    // Dropping the non-owning client leaves the canonical host running.
    assert_eq!(paths.probe_live_host().unwrap(), Some(live_status));

    // Shutting down the owning host cleans up socket + status and releases host.lock.
    shutdown.cancel();
    server.await.unwrap().unwrap();
    assert!(!paths.socket.exists());
    assert!(!paths.status.exists());
    assert_eq!(paths.probe_live_host().unwrap(), None);
}

#[tokio::test]
async fn stale_socket_and_status_recover_cleanly_while_symlinks_are_rejected() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let endpoint_root = dir.path().join("run");
    std::fs::create_dir_all(&endpoint_root).unwrap();
    std::fs::set_permissions(&endpoint_root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let paths = HostEndpointPaths::from_endpoint_dir(&endpoint_root).unwrap();

    // Simulate a crashed host: unlocked host.lock + leftover Unix socket + stale host.json.
    std::fs::write(&paths.lock, b"").unwrap();
    std::fs::set_permissions(&paths.lock, std::fs::Permissions::from_mode(0o600)).unwrap();
    let stale_listener = UnixListener::bind(&paths.socket).unwrap();
    std::fs::set_permissions(&paths.socket, std::fs::Permissions::from_mode(0o600)).unwrap();
    drop(stale_listener); // Socket file remains on disk after crash.

    let stale_boot_id = Uuid::new_v4();
    let stale_status = serde_json::json!({
        "version": 2,
        "local_attachment_protocol_version": 4,
        "boot_id": stale_boot_id,
        "pid": 999_999_u32,
        "owner_kind": "cli",
        "readiness": "ready",
        "socket": paths.socket,
    });
    std::fs::write(&paths.status, serde_json::to_vec(&stale_status).unwrap()).unwrap();
    std::fs::set_permissions(&paths.status, std::fs::Permissions::from_mode(0o600)).unwrap();

    // Unlocked host.lock means probe_live_host treats this as stale/offline.
    assert_eq!(paths.probe_live_host().unwrap(), None);

    // Fresh boot acquires host.lock, removes stale socket/status, and comes up with a new boot_id.
    let host = AlanOsHost::boot(ephemeral_config(HostOwnerKind::Cli), paths.clone())
        .await
        .unwrap();
    let new_boot_id = host.status().boot_id;
    assert_ne!(new_boot_id, stale_boot_id);
    assert_eq!(
        paths.probe_live_host().unwrap().map(|s| s.boot_id),
        Some(new_boot_id)
    );

    let shutdown = CancellationToken::new();
    let shutdown_req = shutdown.clone();
    let server =
        tokio::spawn(async move { host.serve_until(shutdown_req.cancelled_owned()).await });

    let attachment = LocalAttachment::new(paths.clone()).connect().await.unwrap();
    assert_eq!(attachment.boot_id, new_boot_id);
    drop(attachment);

    shutdown.cancel();
    server.await.unwrap().unwrap();

    // Symlinked stale socket must be rejected fail-closed.
    let target = dir.path().join("target-file");
    std::fs::write(&target, b"do-not-delete").unwrap();
    std::os::unix::fs::symlink(&target, &paths.socket).unwrap();
    let symlink_err = AlanOsHost::boot(ephemeral_config(HostOwnerKind::Cli), paths)
        .await
        .err()
        .expect("boot must refuse to remove a symlinked socket");
    assert!(
        symlink_err.to_string().contains("symlink"),
        "expected symlink rejection, got: {symlink_err:?}"
    );
    assert!(target.exists());
}

#[tokio::test]
async fn concurrent_workstreams_inside_one_host_isolate_mounts_from_root_and_siblings() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let endpoint_root = dir.path().join("run");
    let project_a = dir.path().join("project-a");
    let project_b = dir.path().join("project-b");
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_b).unwrap();
    std::fs::write(project_a.join("secret_a.txt"), "alpha-secret").unwrap();
    std::fs::write(project_b.join("secret_b.txt"), "beta-secret").unwrap();

    let paths = HostEndpointPaths::from_endpoint_dir(&endpoint_root).unwrap();
    let host = AlanOsHost::boot(ephemeral_config(HostOwnerKind::Cli), paths.clone())
        .await
        .unwrap();
    let boot_id = host.status().boot_id;
    let root_pid = host.root_pid().as_u64();
    let host_mount_service = host.host_mount_service();

    let shutdown = CancellationToken::new();
    let shutdown_req = shutdown.clone();
    let server =
        tokio::spawn(async move { host.serve_until(shutdown_req.cancelled_owned()).await });

    let command_plane = HostCommandPlane::new(paths.clone());

    // Spawn two concurrent scoped Workstream Processes with distinct Host Mounts and postures.
    let ws_a = command_plane
        .open_session(OpenSessionRequest {
            trust_posture: Some(TrustPosture::Governed),
            host_mounts: vec![SessionMountSpec {
                host_path: project_a.clone(),
                access: HostMountAccess::ReadWrite,
                saved_grant_id: None,
                saved_grant_revision: None,
            }],
            ..Default::default()
        })
        .await
        .unwrap();
    let ws_b = command_plane
        .open_session(OpenSessionRequest {
            trust_posture: Some(TrustPosture::ConfinedTrusted),
            host_mounts: vec![SessionMountSpec {
                host_path: project_b.clone(),
                access: HostMountAccess::ReadOnly,
                saved_grant_id: None,
                saved_grant_revision: None,
            }],
            ..Default::default()
        })
        .await
        .unwrap();

    assert_eq!(ws_a.boot_id, boot_id);
    assert_eq!(ws_b.boot_id, boot_id);
    assert_ne!(ws_a.pid, root_pid);
    assert_ne!(ws_b.pid, root_pid);
    assert_ne!(ws_a.pid, ws_b.pid);
    assert_eq!(ws_a.grants.len(), 1);
    assert_eq!(ws_b.grants.len(), 1);

    let mount_a = PathBuf::from(&ws_a.grants[0].grant.namespace_path);
    let mount_b = PathBuf::from(&ws_b.grants[0].grant.namespace_path);
    assert_ne!(mount_a, mount_b);

    // 1. `/agent/root` must receive ZERO mounts from Workstream A or Workstream B.
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    assert!(
        host_mount_service
            .project_knowledge_roots(root_pid)
            .is_empty(),
        "root must not inherit Workstream Host Mounts"
    );
    let root_binding = host_mount_service
        .reconcile(
            root_pid,
            ToolExecutionBinding::awaiting_host_projection(PathBuf::from("/"), scratch.clone()),
        )
        .unwrap();
    assert!(
        !root_binding.has_adapter(),
        "root must not have any Host Mount Tool adapter"
    );

    // 2. Workstream A sees ONLY project_a, never project_b.
    assert_eq!(
        host_mount_service.project_knowledge_roots(ws_a.pid),
        vec![mount_a.clone()]
    );
    let binding_a = host_mount_service
        .reconcile(
            ws_a.pid,
            ToolExecutionBinding::awaiting_host_projection(mount_a.clone(), scratch.clone()),
        )
        .unwrap();
    let adapter_a = binding_a.adapter().expect("Workstream A must have adapter");
    assert_eq!(
        adapter_a
            .resolve_path(&mount_a, &mount_a.join("secret_a.txt"))
            .unwrap(),
        dunce::canonicalize(&project_a)
            .unwrap()
            .join("secret_a.txt")
    );
    assert!(
        adapter_a
            .resolve_path(&mount_a, &mount_b.join("secret_b.txt"))
            .is_err(),
        "Workstream A must not resolve Workstream B's mount"
    );

    // 3. Workstream B sees ONLY project_b, never project_a.
    assert_eq!(
        host_mount_service.project_knowledge_roots(ws_b.pid),
        vec![mount_b.clone()]
    );
    let binding_b = host_mount_service
        .reconcile(
            ws_b.pid,
            ToolExecutionBinding::awaiting_host_projection(mount_b.clone(), scratch.clone()),
        )
        .unwrap();
    let adapter_b = binding_b.adapter().expect("Workstream B must have adapter");
    assert_eq!(
        adapter_b
            .resolve_path(&mount_b, &mount_b.join("secret_b.txt"))
            .unwrap(),
        dunce::canonicalize(&project_b)
            .unwrap()
            .join("secret_b.txt")
    );
    assert!(
        adapter_b
            .resolve_path(&mount_b, &mount_a.join("secret_a.txt"))
            .is_err(),
        "Workstream B must not resolve Workstream A's mount"
    );

    // 4. Both Workstreams are visible over aP (`/agent/<pid>`) from a single client attachment.
    let attachment = LocalAttachment::new(paths.clone()).connect().await.unwrap();
    let shell = Shell::new(attachment.root.clone());
    assert!(shell.ls(&ws_a.agent_path).await.is_ok());
    assert!(shell.ls(&ws_b.agent_path).await.is_ok());

    // 6. Closing Workstream A leaves Workstream B and `/agent/root` unaffected; closing root fails.
    command_plane.close_session(ws_a.pid).await.unwrap();
    assert!(shell.ls(&ws_b.agent_path).await.is_ok());
    assert!(shell.ls("/agent/root").await.is_ok());
    assert!(command_plane.close_session(root_pid).await.is_err());

    drop(attachment);
    shutdown.cancel();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn host_command_plane_approves_single_use_layer2_secret_read_override() {
    use alan_ap::{ErrorCode, Fid, InProcessTransport, OpenMode, Request, Response};
    use alan_kernel::{LiveNamespace, MountFs, Namespace, Pid};

    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let endpoint_root = dir.path().join("run");
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join(".env"), "API_TOKEN=command-plane-secret\n").unwrap();
    std::fs::write(project.join("private.key"), "PRIVATE_KEY\n").unwrap();

    let paths = HostEndpointPaths::from_endpoint_dir(&endpoint_root).unwrap();
    let host = AlanOsHost::boot(ephemeral_config(HostOwnerKind::Cli), paths.clone())
        .await
        .unwrap();
    let host_mount_service = host.host_mount_service();

    let shutdown = CancellationToken::new();
    let shutdown_req = shutdown.clone();
    let server =
        tokio::spawn(async move { host.serve_until(shutdown_req.cancelled_owned()).await });

    let pid = 42_u64;
    let ns = LiveNamespace::new(Namespace::new());
    host_mount_service.register_process(Pid::new(pid), ns.clone());
    let hm = InProcessTransport::new(host_mount_service.file_server_for_process(pid));

    let submit_request = |namespace_path: &'static str| {
        let hm = hm.clone();
        async move {
            hm.call(Request::Walk {
                fid: Fid::ROOT,
                newfid: Fid::new(1),
                names: vec!["requests".into(), "clone".into()],
            })
            .await
            .unwrap();
            hm.call(Request::Open {
                fid: Fid::new(1),
                mode: OpenMode::ReadWrite,
            })
            .await
            .unwrap();
            let Response::Read { data } = hm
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
            let request_id = String::from_utf8(data).unwrap();
            let doc = serde_json::to_vec(&serde_json::json!({
                "namespace_path": namespace_path,
                "access": "read_only",
                "reason": "command plane secret override test",
            }))
            .unwrap();
            hm.call(Request::Write {
                fid: Fid::new(1),
                offset: 0,
                data: doc,
            })
            .await
            .unwrap();
            hm.call(Request::Clunk { fid: Fid::new(1) }).await.unwrap();
            request_id
        }
    };

    let command_plane = HostCommandPlane::new(paths.clone());

    // 1. Mount `/mnt/project` through the live HostCommandPlane.
    let dir_req_id = submit_request("/mnt/project").await;
    let project_grant = command_plane
        .approve_host_mount(&dir_req_id, project.clone())
        .await
        .unwrap();

    let root = InProcessTransport::new(std::sync::Arc::new(MountFs::from_live_namespace(ns)));

    // 2. `.env` fails open with SecretRedacted by default.
    root.call(Request::Walk {
        fid: Fid::ROOT,
        newfid: Fid::new(10),
        names: vec!["mnt".into(), "project".into(), ".env".into()],
    })
    .await
    .unwrap();
    assert_eq!(
        root.call(Request::Open {
            fid: Fid::new(10),
            mode: OpenMode::Read,
        })
        .await,
        Err(ErrorCode::SecretRedacted)
    );
    root.call(Request::Clunk { fid: Fid::new(10) })
        .await
        .unwrap();

    // 3. Request single-use Layer 2 override for `/mnt/project/.env`.
    let secret_req_id = submit_request("/mnt/project/.env").await;
    assert!(
        host_mount_service
            .pending_secret_read_override(&secret_req_id)
            .is_some()
    );

    // Regular directory approval refuses the Layer 2 secret override and leaves it pending.
    assert!(
        command_plane
            .approve_host_mount(&secret_req_id, project.clone())
            .await
            .is_err()
    );
    assert!(
        host_mount_service
            .pending_secret_read_override(&secret_req_id)
            .is_some()
    );

    // 4. Approve through the live HostCommandPlane single-use override endpoint.
    let approved = command_plane
        .approve_secret_read_override(&secret_req_id)
        .await
        .unwrap();
    assert_eq!(approved.id, project_grant.id);
    assert_eq!(
        Shell::new(hm.clone()).ls("/grants").await.unwrap(),
        vec![project_grant.id]
    );

    // 5. First read of `.env` succeeds once.
    root.call(Request::Walk {
        fid: Fid::ROOT,
        newfid: Fid::new(11),
        names: vec!["mnt".into(), "project".into(), ".env".into()],
    })
    .await
    .unwrap();
    root.call(Request::Open {
        fid: Fid::new(11),
        mode: OpenMode::Read,
    })
    .await
    .unwrap();
    let Response::Read { data } = root
        .call(Request::Read {
            fid: Fid::new(11),
            offset: 0,
            count: 256,
        })
        .await
        .unwrap()
    else {
        panic!("expected .env read bytes");
    };
    assert_eq!(data, b"API_TOKEN=command-plane-secret\n");
    root.call(Request::Clunk { fid: Fid::new(11) })
        .await
        .unwrap();

    // 6. Second read of `.env` and sibling `private.key` both fail closed as SecretRedacted.
    for (fid_num, name) in [(12, ".env"), (13, "private.key")] {
        let fid = Fid::new(fid_num);
        root.call(Request::Walk {
            fid: Fid::ROOT,
            newfid: fid,
            names: vec!["mnt".into(), "project".into(), name.into()],
        })
        .await
        .unwrap();
        assert_eq!(
            root.call(Request::Open {
                fid,
                mode: OpenMode::Read,
            })
            .await,
            Err(ErrorCode::SecretRedacted),
            "{name} must stay SecretRedacted"
        );
        root.call(Request::Clunk { fid }).await.unwrap();
    }

    shutdown.cancel();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn independent_history_recovers_only_the_selected_project_in_a_new_process() {
    use alan_agent_engine::AgentRuntimeStoreBindings;
    use alan_os_host::ResumeSessionRequest;
    use serde_json::Value;
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let base = tmp.path();
    let paths = HostEndpointPaths::from_endpoint_dir(&base.join("run")).unwrap();
    let process = AgentProcessConfig {
        store_bindings: Some(AgentRuntimeStoreBindings {
            rollouts: base.join("rollouts"),
            metadata: base.join("metadata"),
            cache: base.join("cache"),
            tmp: base.join("tmp"),
            checkpoints: base.join("checkpoints"),
        }),
        ..AgentProcessConfig::default()
    };
    let config = HostBootConfig::ephemeral(
        process,
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    let host = AlanOsHost::boot(config, paths.clone()).await.unwrap();
    let boot_id = host.status().boot_id;
    let shutdown = CancellationToken::new();
    let token = shutdown.clone();
    let server = tokio::spawn(host.serve_until(token.cancelled_owned()));
    let client = HostCommandPlane::new(paths.clone());
    let shell = Shell::new(LocalAttachment::new(paths).connect().await.unwrap().root);
    let open = |name: &str| {
        let host_path = base.join(name).join("same-title");
        std::fs::create_dir_all(&host_path).unwrap();
        OpenSessionRequest {
            ephemeral_rollout: Some(false),
            host_mounts: vec![SessionMountSpec {
                host_path,
                access: HostMountAccess::ReadWrite,
                saved_grant_id: None,
                saved_grant_revision: None,
            }],
            ..Default::default()
        }
    };
    let read = async |path: &str| -> Value {
        serde_json::from_slice(&shell.cat(path).await.unwrap()).unwrap()
    };
    let root = read("/agent/history/catalog").await["current_rollout_id"].clone();
    // A one-shot CLI selects a project without granting a Host mount.
    // Its "/" cwd must never make its recording a Root history candidate.
    let root_recordings = || {
        std::fs::read_dir(base.join("rollouts"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.path().is_file())
            .map(|e| e.file_name())
            .collect::<std::collections::BTreeSet<_>>()
    };
    let before = root_recordings();
    let one_shot = client
        .open_session_at(
            OpenSessionRequest {
                ephemeral_rollout: Some(false),
                ..Default::default()
            },
            Some(base.to_path_buf()),
        )
        .await
        .unwrap();
    assert!(one_shot.grants.is_empty());
    client.close_session(one_shot.pid).await.unwrap();
    assert_eq!(root_recordings(), before);
    assert!(
        std::fs::read_dir(base.join("rollouts/sessions/unmounted"))
            .unwrap()
            .any(|entry| entry.unwrap().path().is_file())
    );
    let a = client.open_session(open("a")).await.unwrap();
    let b = client.open_session(open("b")).await.unwrap();
    let receipt = read(&format!("{}/machine/ui/recovery", a.agent_path)).await;
    let other = read(&format!("{}/machine/ui/recovery", b.agent_path)).await;
    assert_ne!(
        receipt["active_project_fingerprint"],
        other["active_project_fingerprint"]
    );
    let mut selection = ResumeSessionRequest {
        boot_id,
        request_id: Uuid::new_v4(),
        project_fingerprint: receipt["active_project_fingerprint"]
            .as_str()
            .unwrap()
            .into(),
        source_rollout_id: receipt["current_rollout_id"].as_str().unwrap().into(),
        open: open("a"),
    };
    assert!(client.resume_session(selection.clone()).await.is_err());
    client.close_session(a.pid).await.unwrap();
    selection.request_id = Uuid::new_v4();
    let mut wrong = selection.clone();
    wrong.request_id = Uuid::new_v4();
    wrong.open = open("b");
    assert!(client.resume_session(wrong).await.is_err());
    let mut stale = selection.clone();
    stale.boot_id = Uuid::new_v4();
    assert!(client.resume_session(stale).await.is_err());
    let mut temporary = selection.clone();
    temporary.open.ephemeral_rollout = Some(true);
    assert!(client.resume_session(temporary).await.is_err());
    let mut changed = selection.clone();
    changed.request_id = Uuid::new_v4();
    changed.open.host_mounts[0].access = HostMountAccess::ReadOnly;
    assert!(client.resume_session(changed).await.is_err());
    assert!(client.lookup_resume(selection.clone()).await.is_err());
    let scoped = base
        .join("rollouts/sessions")
        .join(&selection.project_fingerprint);
    assert!(std::fs::read_dir(scoped).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains(&selection.source_rollout_id)
    }));
    // Simulate complete eviction of the shared index, including this recording.
    std::fs::create_dir_all(base.join("metadata")).unwrap();
    std::fs::write(
        base.join("metadata/rollout-projects.json"),
        br#"{"entries":{}}"#,
    )
    .unwrap();
    let sibling = client.open_session(open("a")).await.unwrap();
    let bytes = shell
        .read_range_bounded(
            &format!("{}/machine/ui/history", sibling.agent_path),
            0,
            None,
            2 * 1024 * 1024,
            std::time::Duration::from_secs(5),
        )
        .await
        .unwrap();
    let catalog: Value = serde_json::from_slice(&bytes).unwrap();
    let entries = catalog["entries"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e["rollout_id"] == selection.source_rollout_id)
    );
    assert!(
        !entries
            .iter()
            .any(|e| e["rollout_id"] == other["current_rollout_id"])
    );
    let resumed = client.resume_session(selection.clone()).await.unwrap();
    let recovered = client.lookup_resume(selection.clone()).await.unwrap();
    assert_eq!(recovered.pid, resumed.pid);
    let mut altered = selection.clone();
    altered.source_rollout_id = other["current_rollout_id"].as_str().unwrap().to_owned();
    assert!(client.lookup_resume(altered.clone()).await.is_err());
    assert!(client.resume_session(altered).await.is_err());
    let again = client.resume_session(selection).await.unwrap();
    assert_eq!(again.pid, resumed.pid);
    let evidence = read(&format!("{}/machine/ui/recovery", resumed.agent_path)).await;
    assert_eq!(evidence["source_rollout_id"], receipt["current_rollout_id"]);
    assert_ne!(
        evidence["current_rollout_id"],
        receipt["current_rollout_id"]
    );
    assert_eq!(evidence["pid"], resumed.pid);
    assert_eq!(
        read("/agent/history/catalog").await["current_rollout_id"],
        root
    );
    assert_eq!(
        read(&format!("{}/machine/ui/recovery", b.agent_path)).await,
        other
    );
    let path = format!("{}/machine/ui/continuity", resumed.agent_path);
    let observation = shell.cat(&path).await.unwrap();
    let parsed = alan_agent_protocol::continuity::Observation::parse(
        &observation,
        &boot_id.to_string(),
        &resumed.agent_path,
    )
    .unwrap();
    let lines = parsed.summary(true, Some(&[]));
    assert!(
        lines[1].contains("0 actions completed") && lines[1].contains("recovered"),
        "{lines:?}"
    );
    let before: serde_json::Value = serde_json::from_slice(&observation).unwrap();
    assert_eq!(before["runtime"]["mounts"], 1);
    assert!(lines[2].contains("1 Host mount"), "{lines:?}");
    assert!(
        alan_agent_protocol::continuity::Observation::parse(
            &observation,
            &Uuid::new_v4().to_string(),
            &resumed.agent_path
        )
        .is_none()
    );
    client
        .revoke_host_mount(resumed.grants[0].grant.id.clone())
        .await
        .unwrap();
    for file in ["history", "recovery"] {
        assert!(
            shell
                .cat(&format!("{}/machine/ui/{file}", resumed.agent_path))
                .await
                .is_err()
        );
    }
    let after = read(&path).await;
    assert_eq!(after["runtime"]["mounts"], 0);
    let revoked = alan_agent_protocol::continuity::Observation::parse(
        &serde_json::to_vec(&after).unwrap(),
        &boot_id.to_string(),
        &resumed.agent_path,
    )
    .unwrap();
    assert!(!parsed.same_source(&revoked));
    assert!(revoked.summary(true, Some(&[]))[2].contains("0 Host mounts"));
    for pid in [b.pid, sibling.pid, resumed.pid] {
        client.close_session(pid).await.unwrap();
    }
    shutdown.cancel();
    server.await.unwrap().unwrap();
}
