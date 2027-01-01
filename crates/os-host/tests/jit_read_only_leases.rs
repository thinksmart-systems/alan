//! Behavior-driven integration tests for Phase A PR A3 (ADR-0073):
//! - User-initiated Workstream borrows a sibling repo via `/mnt/catalog` + `request_mount(read_only)`
//!   with zero human Yield, readable over both `aP` and live Seatbelt/Landlock OS sandbox.
//! - Layer 1 structural exclusions and `extra_denylist` fail closed (no pending request); Layer 2
//!   files inside leased sibling repos stay `secret-redacted` and require single-use human Yield.
//! - Write escalation (`read_write`) on a leased sibling repo pauses as `pending` for explicit human
//!   Yield before upgrading cleanly.
//! - Externally/event-triggered automated workers cannot derive zero-prompt JIT Read-Only Leases
//!   and must pause as `pending` for human authorization.
//! - User one-click revocation (via `HostCommandPlane`), parent `/mnt/workstation` revocation
//!   cascade, and Workstream exit immediately invalidate open `aP` fids and OS sandbox access.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, reason = "integration test fixtures fail fast")
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use alan_agent_engine::tools::{ToolExecutionAuthority, ToolExecutionBinding};
use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry};
use alan_agent_protocol::ToolCapability;
use alan_ap::{ErrorCode, Fid, InProcessTransport, OpenMode, Request, Response};
use alan_kernel::{MountFs, Pid};
use alan_llm::MockLlmProvider;
use alan_os_host::{
    AlanOsHost, CATALOG_MOUNT_PATH, HostBootConfig, HostCommandPlane, HostEndpointPaths,
    HostOwnerKind, LocalAttachment, OpenSessionRequest, WORKSTATION_GRANT_ID,
    WORKSTATION_MOUNT_PATH, WorkstationConfig, WorkstationReadRootConfig,
};
use alan_service_manager::{
    CatalogReposDocument, HostMountGrantRecord, JIT_RO_LEASE_PROVENANCE, SessionLaunchOptions,
};
use alan_shell::Shell;
use tokio_util::sync::CancellationToken;

fn create_synthetic_workstation_home() -> tempfile::TempDir {
    // Keep synthetic Workstation home outside `/tmp` so Linux Landlock's ambient writable
    // `/tmp` rule cannot mask read-only enforcement.
    let parent = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let dir = tempfile::Builder::new()
        .prefix(".alan-jit-lease-test-")
        .tempdir_in(parent)
        .unwrap();
    let home = dir.path();

    std::fs::create_dir_all(home.join("Developer/alpha/.git")).unwrap();
    std::fs::write(
        home.join("Developer/alpha/Cargo.toml"),
        "[package]\nname = \"alpha\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(home.join("Developer/alpha/src")).unwrap();
    std::fs::write(
        home.join("Developer/alpha/src/lib.rs"),
        "pub fn alpha_api() -> u32 { 42 }\n",
    )
    .unwrap();
    std::fs::write(
        home.join("Developer/alpha/.env"),
        "API_SECRET=super-secret-alpha\n",
    )
    .unwrap();
    std::fs::write(
        home.join("Developer/alpha/.env.example"),
        "API_SECRET=example\n",
    )
    .unwrap();
    std::fs::write(home.join("Developer/alpha/private.key"), "PRIVATE-KEY\n").unwrap();

    std::fs::create_dir_all(home.join("Developer/beta/.git")).unwrap();
    std::fs::write(
        home.join("Developer/beta/package.json"),
        "{\"name\":\"beta\"}\n",
    )
    .unwrap();
    std::fs::write(
        home.join("Developer/beta/index.js"),
        "export const ok = 1;\n",
    )
    .unwrap();
    std::fs::write(
        home.join("Developer/beta/.env"),
        "API_SECRET=super-secret-beta\n",
    )
    .unwrap();

    std::fs::create_dir_all(home.join("Developer/secret-vault/.git")).unwrap();
    std::fs::write(home.join("Developer/secret-vault/secret.txt"), "VAULT\n").unwrap();

    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh/id_ed25519"), "SSH-KEY").unwrap();
    std::fs::create_dir_all(home.join("Library/Keychains")).unwrap();
    std::fs::write(home.join("Library/Keychains/login.keychain"), "KEYCHAIN").unwrap();

    dir
}

fn workstation_boot_config(config: WorkstationConfig, home_dir: &Path) -> HostBootConfig {
    HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .with_owner_kind(HostOwnerKind::Cli)
    .with_workstation_config_for_home(config, home_dir.to_path_buf())
}

fn assert_no_raw_host_path(text: &str, home_dir: &Path, label: &str) {
    let raw = home_dir.to_string_lossy();
    assert!(
        !text.contains(raw.as_ref()),
        "{label} leaked raw host path `{raw}`: {text}"
    );
    if let Ok(canonical) = std::fs::canonicalize(home_dir) {
        let canon = canonical.to_string_lossy();
        assert!(
            !text.contains(canon.as_ref()),
            "{label} leaked canonical host path `{canon}`: {text}"
        );
    }
}

async fn submit_mount_request_in_namespace(
    transport: &InProcessTransport,
    namespace_path: &str,
    access: &str,
    reason: &str,
) -> Result<String, ErrorCode> {
    submit_mount_request_with_prefix(
        transport,
        &["mnt", "host-mount", "requests", "clone"],
        namespace_path,
        access,
        reason,
    )
    .await
}

async fn submit_mount_request_on_service(
    service: &Arc<alan_service_manager::HostMountService>,
    pid: u64,
    namespace_path: &str,
    access: &str,
    reason: &str,
) -> Result<String, ErrorCode> {
    let transport = InProcessTransport::new(service.file_server_for_process(pid));
    submit_mount_request_with_prefix(
        &transport,
        &["requests", "clone"],
        namespace_path,
        access,
        reason,
    )
    .await
}

async fn submit_mount_request_with_prefix(
    transport: &InProcessTransport,
    clone_path: &[&str],
    namespace_path: &str,
    access: &str,
    reason: &str,
) -> Result<String, ErrorCode> {
    let fid = Fid::new(901);
    transport
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: fid,
            names: clone_path.iter().map(|s| (*s).to_string()).collect(),
        })
        .await?;
    transport
        .call(Request::Open {
            fid,
            mode: OpenMode::ReadWrite,
        })
        .await?;
    let Response::Read { data } = transport
        .call(Request::Read {
            fid,
            offset: 0,
            count: 128,
        })
        .await?
    else {
        let _ = transport.call(Request::Clunk { fid }).await;
        return Err(ErrorCode::Io);
    };
    let request_id = String::from_utf8(data).map_err(|_| ErrorCode::Io)?;
    let doc = serde_json::to_vec(&serde_json::json!({
        "namespace_path": namespace_path,
        "access": access,
        "reason": reason,
    }))
    .map_err(|_| ErrorCode::Io)?;
    let write_res = transport
        .call(Request::Write {
            fid,
            offset: 0,
            data: doc,
        })
        .await;
    let clunk_res = transport.call(Request::Clunk { fid }).await;
    write_res?;
    clunk_res?;
    Ok(request_id)
}

async fn request_status_on_service(
    service: &Arc<alan_service_manager::HostMountService>,
    pid: u64,
    request_id: &str,
) -> String {
    let shell = Shell::new(InProcessTransport::new(
        service.file_server_for_process(pid),
    ));
    String::from_utf8(
        shell
            .cat(&format!("/requests/{request_id}/status"))
            .await
            .unwrap(),
    )
    .unwrap()
    .trim()
    .to_string()
}

#[tokio::test]
async fn user_workstream_borrows_sibling_repo_via_catalog_with_zero_yield_and_secret_guard() {
    let home_dir = create_synthetic_workstation_home();
    let home = home_dir.path();
    let config = WorkstationConfig {
        read_root: WorkstationReadRootConfig {
            extra_denylist: vec![PathBuf::from("Developer/secret-vault")],
            ..WorkstationReadRootConfig::default()
        },
    };
    let manager = workstation_boot_config(config, home)
        .boot_foreground()
        .await
        .unwrap();
    let host_mount = manager.host_mount();

    let ws_pid = manager
        .open_session(SessionLaunchOptions::default())
        .await
        .unwrap()
        .pid;
    let ws_ns = manager.live_namespace_for_pid(ws_pid).await.unwrap();
    let ws_transport = InProcessTransport::new(Arc::new(MountFs::from_live_namespace(ws_ns)));
    let ws_shell = Shell::new(ws_transport.clone());

    // Workstream initially cannot see `/mnt/workstation`.
    assert!(ws_shell.ls(WORKSTATION_MOUNT_PATH).await.is_err());

    // Discover sibling repos through `/mnt/catalog/repos.json` (zero raw Host paths).
    let repos_bytes = ws_shell
        .cat(&format!("{CATALOG_MOUNT_PATH}/repos.json"))
        .await
        .unwrap();
    let repos_text = String::from_utf8(repos_bytes.clone()).unwrap();
    assert_no_raw_host_path(&repos_text, home, "/mnt/catalog/repos.json");
    let repos_doc: CatalogReposDocument = serde_json::from_slice(&repos_bytes).unwrap();
    let alpha_repo = repos_doc
        .repositories
        .iter()
        .find(|r| r.id == "developer-alpha")
        .expect("developer-alpha present in catalog");
    assert_eq!(
        alpha_repo.catalog_path,
        "/mnt/catalog/repos/developer-alpha"
    );

    // Borrow sibling repo via `request_mount(read_only)` using logical `/mnt/catalog/repos/<id>`.
    let lease_id = submit_mount_request_in_namespace(
        &ws_transport,
        &alpha_repo.catalog_path,
        "read_only",
        "Inspect sibling repo alpha",
    )
    .await
    .unwrap();

    // Immediately settled as approved with provenance `jit-ro-lease` (zero human Yield!).
    let status = String::from_utf8(
        ws_shell
            .cat(&format!("/mnt/host-mount/requests/{lease_id}/status"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(status.trim(), "approved");
    let grant_id = String::from_utf8(
        ws_shell
            .cat(&format!("/mnt/host-mount/requests/{lease_id}/grant"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(grant_id.trim(), lease_id);

    let record_bytes = ws_shell
        .cat(&format!("/mnt/host-mount/grants/{lease_id}/record"))
        .await
        .unwrap();
    let record_text = String::from_utf8(record_bytes.clone()).unwrap();
    assert_no_raw_host_path(&record_text, home, "grant record");
    let record: HostMountGrantRecord = serde_json::from_slice(&record_bytes).unwrap();
    assert_eq!(record.provenance, JIT_RO_LEASE_PROVENANCE);
    assert_eq!(record.namespace_path, "/mnt/workstation/Developer/alpha");
    assert_eq!(record.owner_pid, Some(ws_pid.as_u64()));
    assert!(record.active);

    // 1. Ordinary files in leased sibling repo are immediately readable over `aP`.
    assert_eq!(
        ws_shell
            .cat("/mnt/workstation/Developer/alpha/src/lib.rs")
            .await
            .unwrap(),
        b"pub fn alpha_api() -> u32 { 42 }\n"
    );
    assert_eq!(
        ws_shell
            .cat("/mnt/workstation/Developer/alpha/.env.example")
            .await
            .unwrap(),
        b"API_SECRET=example\n"
    );
    // Unleased sibling repo `beta` stays invisible!
    assert!(
        ws_shell
            .ls("/mnt/workstation/Developer/beta")
            .await
            .is_err()
    );

    // 2. Writes fail closed over `aP`.
    assert!(
        ws_shell
            .write("/mnt/workstation/Developer/alpha/src/lib.rs", b"tamper")
            .await
            .is_err()
    );

    // 3. Layer 2 `.env` / `private.key` remain visible in readdir and return `SecretRedacted`.
    let alpha_entries = ws_shell
        .ls("/mnt/workstation/Developer/alpha")
        .await
        .unwrap();
    assert!(alpha_entries.iter().any(|e| e == ".env"));
    assert!(alpha_entries.iter().any(|e| e == "private.key"));
    for secret in [".env", "private.key"] {
        let fid = Fid::new(920);
        ws_transport
            .call(Request::Walk {
                fid: Fid::ROOT,
                newfid: fid,
                names: vec![
                    "mnt".into(),
                    "workstation".into(),
                    "Developer".into(),
                    "alpha".into(),
                    secret.into(),
                ],
            })
            .await
            .unwrap();
        assert_eq!(
            ws_transport
                .call(Request::Open {
                    fid,
                    mode: OpenMode::Read,
                })
                .await,
            Err(ErrorCode::SecretRedacted)
        );
        ws_transport.call(Request::Clunk { fid }).await.unwrap();
    }

    // Requesting `read_only` on a Layer 2 secret file inside the leased sibling repo pauses as
    // `pending` for explicit single-use human Yield, while targeting a Layer 2 file outside any
    // active parent projection fails closed with `NoAccess` (Phase A1 Secret Guard invariant).
    let env_req = submit_mount_request_in_namespace(
        &ws_transport,
        "/mnt/workstation/Developer/alpha/.env",
        "read_only",
        "Need secret value",
    )
    .await
    .unwrap();
    let env_status = String::from_utf8(
        ws_shell
            .cat(&format!("/mnt/host-mount/requests/{env_req}/status"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        env_status.trim(),
        "pending",
        "Layer 2 target inside leased repo must pause as pending for single-use human Yield"
    );
    assert_eq!(
        submit_mount_request_in_namespace(
            &ws_transport,
            "/mnt/workstation/Developer/beta/.env",
            "read_only",
            "Try secret file without active parent mount",
        )
        .await,
        Err(ErrorCode::NoAccess),
        "Layer 2 target without an active parent projection must fail closed"
    );

    // 4. Layer 1 paths and `extra_denylist` fail closed with `NoAccess` (no pending request).
    for forbidden in [
        "/mnt/workstation/.ssh",
        "/mnt/workstation/Library/Keychains",
        "/mnt/workstation/Developer/secret-vault",
    ] {
        assert_eq!(
            submit_mount_request_in_namespace(
                &ws_transport,
                forbidden,
                "read_only",
                "Try forbidden path",
            )
            .await,
            Err(ErrorCode::NoAccess),
            "Layer 1 / extra_denylist path {forbidden} must fail closed"
        );
    }

    // 5. Out-of-domain paths pause as `pending` for human Yield.
    let outside_req = submit_mount_request_in_namespace(
        &ws_transport,
        "/mnt/outside",
        "read_only",
        "Need external directory",
    )
    .await
    .unwrap();
    assert_eq!(
        String::from_utf8(
            ws_shell
                .cat(&format!("/mnt/host-mount/requests/{outside_req}/status"))
                .await
                .unwrap(),
        )
        .unwrap()
        .trim(),
        "pending"
    );

    // 6. Native OS sandbox (Seatbelt / Landlock) reflects the JIT RO Lease: reads ordinary files,
    //    blocks writes, and blocks Layer 2 `.env`.
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let reconciled = host_mount
        .reconcile(
            ws_pid.as_u64(),
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from("/"),
                scratch.path().to_path_buf(),
            ),
        )
        .unwrap();
    let adapter = reconciled.adapter().unwrap();
    let (shell_cwd, shell_sandbox) = adapter
        .shell_execution_at(
            Path::new("/"),
            Path::new("/mnt/workstation/Developer/alpha"),
        )
        .unwrap();
    let read_res = shell_sandbox
        .exec_with_timeout_and_capability(
            "cat src/lib.rs",
            &shell_cwd,
            None,
            Some(ToolCapability::Read),
        )
        .await
        .unwrap();
    assert_eq!(read_res.exit_code, 0);
    assert_eq!(read_res.stdout, "pub fn alpha_api() -> u32 { 42 }\n");

    let write_attempt = shell_sandbox
        .exec_with_timeout_and_capability(
            "touch blocked.txt",
            &shell_cwd,
            None,
            Some(ToolCapability::Read),
        )
        .await;
    assert!(
        write_attempt.is_err() || write_attempt.as_ref().is_ok_and(|res| res.exit_code != 0),
        "OS sandbox must block writes inside leased sibling repo"
    );
    assert!(!home.join("Developer/alpha/blocked.txt").exists());

    let env_attempt = shell_sandbox
        .exec_with_timeout_and_capability("cat .env", &shell_cwd, None, Some(ToolCapability::Read))
        .await;
    assert!(
        env_attempt.is_err() || env_attempt.as_ref().is_ok_and(|res| res.exit_code != 0),
        "OS sandbox must block Layer 2 `.env` inside leased sibling repo"
    );

    manager.close_session(ws_pid).await.unwrap();
    manager.shutdown().await.unwrap();
}

#[tokio::test]
async fn write_escalation_on_leased_sibling_repo_pauses_for_human_yield() {
    let home_dir = create_synthetic_workstation_home();
    let home = home_dir.path();
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).unwrap();
    let host = AlanOsHost::boot(
        workstation_boot_config(WorkstationConfig::default(), home),
        paths.clone(),
    )
    .await
    .unwrap();
    let host_mount = host.host_mount_service();

    let shutdown = CancellationToken::new();
    let shutdown_req = shutdown.clone();
    let server =
        tokio::spawn(async move { host.serve_until(shutdown_req.cancelled_owned()).await });

    let command_plane = HostCommandPlane::new(paths.clone());
    let ws = command_plane
        .open_session(OpenSessionRequest::default())
        .await
        .unwrap();

    // First acquire zero-prompt JIT RO Lease.
    let ro_lease = submit_mount_request_on_service(
        &host_mount,
        ws.pid,
        "/mnt/catalog/repos/developer-alpha",
        "read_only",
        "Read sibling alpha",
    )
    .await
    .unwrap();
    assert_eq!(
        request_status_on_service(&host_mount, ws.pid, &ro_lease).await,
        "approved"
    );

    // Escalating that exact leased sibling repo to `read_write` MUST pause as `pending`!
    let rw_req = submit_mount_request_on_service(
        &host_mount,
        ws.pid,
        "/mnt/catalog/repos/developer-alpha",
        "read_write",
        "Need to edit sibling alpha",
    )
    .await
    .unwrap();
    assert_eq!(
        request_status_on_service(&host_mount, ws.pid, &rw_req).await,
        "pending"
    );

    // Explicit human approval upgrades the mount to read_write and retires the RO lease.
    let approved = command_plane
        .approve_host_mount(&rw_req, home.join("Developer/alpha"))
        .await
        .unwrap();
    assert_eq!(approved.namespace_path, "/mnt/workstation/Developer/alpha");
    assert!(!host_mount.grant_record(&ro_lease).unwrap().active);

    // Verify OS sandbox now allows writes to the explicitly approved `read_write` grant.
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let reconciled = host_mount
        .reconcile(
            ws.pid,
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from("/"),
                scratch.path().to_path_buf(),
            ),
        )
        .unwrap();
    let adapter = reconciled.adapter().unwrap();
    assert!(
        adapter
            .sandbox()
            .unwrap()
            .is_writable(&home.join("Developer/alpha/src/lib.rs"))
    );

    command_plane.close_session(ws.pid).await.unwrap();
    shutdown.cancel();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn external_trigger_automated_worker_cannot_derive_jit_ro_lease() {
    let home_dir = create_synthetic_workstation_home();
    let home = home_dir.path();
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).unwrap();
    let host = AlanOsHost::boot(
        workstation_boot_config(WorkstationConfig::default(), home),
        paths.clone(),
    )
    .await
    .unwrap();
    let host_mount = host.host_mount_service();

    let shutdown = CancellationToken::new();
    let shutdown_req = shutdown.clone();
    let server =
        tokio::spawn(async move { host.serve_until(shutdown_req.cancelled_owned()).await });

    let command_plane = HostCommandPlane::new(paths.clone());
    let automated_worker = command_plane
        .open_session(OpenSessionRequest {
            external_trigger: true,
            ..OpenSessionRequest::default()
        })
        .await
        .unwrap();

    for target in [
        "/mnt/catalog/repos/developer-alpha",
        "/mnt/workstation/Developer/alpha",
    ] {
        let req_id = submit_mount_request_on_service(
            &host_mount,
            automated_worker.pid,
            target,
            "read_only",
            "Webhook worker wants sibling repo",
        )
        .await
        .unwrap();
        assert_eq!(
            request_status_on_service(&host_mount, automated_worker.pid, &req_id).await,
            "pending",
            "externally-triggered worker must pause for human authorization on {target}"
        );
        let worker_hm = Shell::new(InProcessTransport::new(
            host_mount.file_server_for_process(automated_worker.pid),
        ));
        assert!(
            worker_hm
                .cat(&format!("/requests/{req_id}/grant"))
                .await
                .unwrap()
                .is_empty()
        );
    }
    assert!(
        host_mount
            .guest_projection(Pid::new(automated_worker.pid))
            .unwrap()
            .is_none()
    );

    command_plane
        .close_session(automated_worker.pid)
        .await
        .unwrap();
    shutdown.cancel();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn user_revocation_parent_revocation_and_workstream_exit_immediately_invalidate_leases() {
    let home_dir = create_synthetic_workstation_home();
    let home = home_dir.path();
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).unwrap();
    let host = AlanOsHost::boot(
        workstation_boot_config(WorkstationConfig::default(), home),
        paths.clone(),
    )
    .await
    .unwrap();
    let host_mount = host.host_mount_service();

    let shutdown = CancellationToken::new();
    let shutdown_req = shutdown.clone();
    let server =
        tokio::spawn(async move { host.serve_until(shutdown_req.cancelled_owned()).await });

    let command_plane = HostCommandPlane::new(paths.clone());
    let attachment = LocalAttachment::new(paths.clone()).connect().await.unwrap();
    let client_shell = Shell::new(attachment.root.clone());

    // Case A: User one-click revocation invalidates open aP fid, client grant view & OS sandbox.
    let ws_a = command_plane
        .open_session(OpenSessionRequest::default())
        .await
        .unwrap();
    let lease_a = submit_mount_request_on_service(
        &host_mount,
        ws_a.pid,
        "/mnt/catalog/repos/developer-alpha",
        "read_only",
        "Borrow alpha",
    )
    .await
    .unwrap();

    // TUI/GUI LocalAttachment client sees the active JIT RO Lease over `aP` with zero host paths.
    let record_bytes = client_shell
        .cat(&format!("/mnt/host-mount/grants/{lease_a}/record"))
        .await
        .unwrap();
    let record_text = String::from_utf8(record_bytes.clone()).unwrap();
    assert_no_raw_host_path(&record_text, home, "client grant record");
    let record: HostMountGrantRecord = serde_json::from_slice(&record_bytes).unwrap();
    assert_eq!(record.provenance, JIT_RO_LEASE_PROVENANCE);
    assert_eq!(record.owner_pid, Some(ws_a.pid));
    assert!(record.active);

    // Open a live fid through the projected read-only tree before revoking.
    let proj_a = host_mount
        .guest_projection(Pid::new(ws_a.pid))
        .unwrap()
        .unwrap();
    let tree_a = InProcessTransport::new(Arc::new(MountFs::new(proj_a.namespace)));
    let open_fid_a = Fid::new(930);
    tree_a
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: open_fid_a,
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
    tree_a
        .call(Request::Open {
            fid: open_fid_a,
            mode: OpenMode::Read,
        })
        .await
        .unwrap();

    command_plane.revoke_host_mount(&lease_a).await.unwrap();
    assert_eq!(
        tree_a
            .call(Request::Read {
                fid: open_fid_a,
                offset: 0,
                count: 64,
            })
            .await,
        Err(ErrorCode::NoAccess)
    );
    assert!(!host_mount.guest_projection_live(Pid::new(ws_a.pid), &proj_a.guard));

    let revoked_record: HostMountGrantRecord = serde_json::from_slice(
        &client_shell
            .cat(&format!("/mnt/host-mount/grants/{lease_a}/record"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(!revoked_record.active);

    let scratch_a = tempfile::tempdir_in("/tmp").unwrap();
    let reconciled_after_revoke = host_mount
        .reconcile(
            ws_a.pid,
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from("/"),
                scratch_a.path().to_path_buf(),
            ),
        )
        .unwrap();
    // With its only lease revoked, the Workstream has no Host Mount sandbox adapter at all.
    assert!(reconciled_after_revoke.adapter().is_none());

    // Case B: Workstream exit immediately revokes its lifecycle-bound JIT RO Lease.
    let ws_b = command_plane
        .open_session(OpenSessionRequest::default())
        .await
        .unwrap();
    let lease_b = submit_mount_request_on_service(
        &host_mount,
        ws_b.pid,
        "/mnt/catalog/repos/developer-beta",
        "read_only",
        "Borrow beta",
    )
    .await
    .unwrap();
    let proj_b = host_mount
        .guest_projection(Pid::new(ws_b.pid))
        .unwrap()
        .unwrap();
    let tree_b = InProcessTransport::new(Arc::new(MountFs::new(proj_b.namespace)));
    let open_fid_b = Fid::new(931);
    tree_b
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: open_fid_b,
            names: vec![
                "mnt".into(),
                "workstation".into(),
                "Developer".into(),
                "beta".into(),
                "index.js".into(),
            ],
        })
        .await
        .unwrap();
    tree_b
        .call(Request::Open {
            fid: open_fid_b,
            mode: OpenMode::Read,
        })
        .await
        .unwrap();

    command_plane.close_session(ws_b.pid).await.unwrap();
    assert!(!host_mount.grant_record(&lease_b).unwrap().active);
    assert!(!host_mount.guest_projection_live(Pid::new(ws_b.pid), &proj_b.guard));
    assert_eq!(
        tree_b
            .call(Request::Read {
                fid: open_fid_b,
                offset: 0,
                count: 64,
            })
            .await,
        Err(ErrorCode::NoAccess)
    );

    // Case C: Revoking Personal Root's `/mnt/workstation` grant cascades to derived JIT leases.
    let lease_c = submit_mount_request_on_service(
        &host_mount,
        ws_a.pid,
        "/mnt/catalog/repos/developer-beta",
        "read_only",
        "Borrow beta before workstation revoke",
    )
    .await
    .unwrap();
    let active = host_mount.grant_record(&lease_c).unwrap();
    assert!(active.active);
    let adapter = host_mount
        .reconcile(
            ws_a.pid,
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from(&active.namespace_path),
                scratch_a.path().to_owned(),
            ),
        )
        .unwrap()
        .adapter()
        .unwrap();
    let sandbox = adapter.shell_sandbox().unwrap();
    let file = adapter.cwd().unwrap().join("index.js");
    assert!(!sandbox.read(&file).await.unwrap().is_empty());
    command_plane
        .revoke_host_mount(WORKSTATION_GRANT_ID)
        .await
        .unwrap();
    assert!(!host_mount.grant_record(&lease_c).unwrap().active);
    assert!(sandbox.read(&file).await.is_err());

    command_plane.close_session(ws_a.pid).await.unwrap();
    shutdown.cancel();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn narrowed_workstation_root_leases_legitimate_library_repo_while_default_home_blocks_library()
 {
    let home_dir = create_synthetic_workstation_home();
    let home = home_dir.path();
    std::fs::create_dir_all(home.join("Developer/library/.git")).unwrap();
    std::fs::write(
        home.join("Developer/library/Cargo.toml"),
        "[package]\nname = \"library\"\n",
    )
    .unwrap();

    // 1. Narrowed Workstation Read Root (`~/Developer`): `/mnt/catalog/repos/library` and
    //    `/mnt/workstation/library` lease cleanly with zero human Yield.
    let narrowed_cfg = WorkstationConfig {
        read_root: WorkstationReadRootConfig {
            path: Some(home.join("Developer")),
            ..WorkstationReadRootConfig::default()
        },
    };
    let manager = workstation_boot_config(narrowed_cfg, home)
        .boot_foreground()
        .await
        .unwrap();
    let ws_pid = manager
        .open_session(SessionLaunchOptions::default())
        .await
        .unwrap()
        .pid;
    let ws_ns = manager.live_namespace_for_pid(ws_pid).await.unwrap();
    let ws_transport = InProcessTransport::new(Arc::new(MountFs::from_live_namespace(ws_ns)));
    let ws_shell = Shell::new(ws_transport.clone());

    let repos_doc: CatalogReposDocument = serde_json::from_slice(
        &ws_shell
            .cat(&format!("{CATALOG_MOUNT_PATH}/repos.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    let lib_repo = repos_doc
        .repositories
        .iter()
        .find(|r| r.id == "library")
        .expect("narrowed root must list legitimate `library` repo in /mnt/catalog");
    assert_eq!(lib_repo.workstation_path, "/mnt/workstation/library");

    let lease_id = submit_mount_request_in_namespace(
        &ws_transport,
        &lib_repo.catalog_path,
        "read_only",
        "Inspect sibling library repo",
    )
    .await
    .unwrap();
    let status = String::from_utf8(
        ws_shell
            .cat(&format!("/mnt/host-mount/requests/{lease_id}/status"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(status.trim(), "approved");
    assert_eq!(
        ws_shell
            .cat("/mnt/workstation/library/Cargo.toml")
            .await
            .unwrap(),
        b"[package]\nname = \"library\"\n"
    );
    manager.close_session(ws_pid).await.unwrap();
    manager.shutdown().await.unwrap();

    // 2. Default `$HOME` Workstation Read Root: `/mnt/workstation/Library` STILL fails closed!
    let default_mgr = workstation_boot_config(WorkstationConfig::default(), home)
        .boot_foreground()
        .await
        .unwrap();
    let default_ws = default_mgr
        .open_session(SessionLaunchOptions::default())
        .await
        .unwrap()
        .pid;
    let default_ns = default_mgr
        .live_namespace_for_pid(default_ws)
        .await
        .unwrap();
    let default_transport =
        InProcessTransport::new(Arc::new(MountFs::from_live_namespace(default_ns)));
    assert_eq!(
        submit_mount_request_in_namespace(
            &default_transport,
            "/mnt/workstation/Library",
            "read_only",
            "Try macOS ~/Library on default home root",
        )
        .await,
        Err(ErrorCode::NoAccess)
    );
    default_mgr.close_session(default_ws).await.unwrap();
    default_mgr.shutdown().await.unwrap();
}
