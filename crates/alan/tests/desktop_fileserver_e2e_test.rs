#![cfg(unix)]

use std::path::PathBuf;
use std::sync::Arc;

use alan_agent_engine::tools::{ReifiedMountAccess, SandboxHostMount};
use alan_ap::{ErrorCode, ImportedFileServer, InProcessTransport};
use alan_kernel::{Access, MountFs, Namespace, SrvFs};
use alan_service_manager::desktopfs::{
    DESKTOP_MOUNT_PATH, DESKTOP_SRV_HANDLE, DesktopActionOutcome, DesktopActionReceipt,
    DesktopAppDriver, DesktopAppRecord, DesktopFs, DesktopFsConfig, DesktopSnapshot,
    DesktopStatusSnapshot, MemoryDesktopPlatform, NshAppDiscoveryManifest, UnixNshAgentBridge,
    serve_io,
};
use alan_service_manager::{
    FileserverLaunchGrant, FileserverManager, PackageCommand, PackageService, PackageSnapshot,
    ServicePackageExport,
};
use alan_shell::Shell;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

fn current_uid() -> anyhow::Result<u32> {
    let out = std::process::Command::new("id").arg("-u").output()?;
    let uid = String::from_utf8(out.stdout)?.trim().parse::<u32>()?;
    Ok(uid)
}

#[tokio::test]
async fn desktop_fileserver_package_and_unix_nsh_agent_bridge_over_framed_ap() {
    // 1. Verify bundled Quartermaster `desktop-fileserver` package validates and installs cleanly.
    let pkg_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../service-manager/packages/desktop-fileserver");
    assert!(pkg_dir.is_dir(), "missing {}", pkg_dir.display());
    let packages = PackageService::ephemeral().unwrap();
    let snapshot = PackageSnapshot::from_directory(&pkg_dir).unwrap();
    let installed = packages
        .execute(PackageCommand::Install {
            request_id: "install-desktop-fs".to_string(),
            package_id: "desktop-fileserver".to_string(),
            snapshot,
        })
        .unwrap();
    assert!(installed.success, "{}", installed.message);
    let record = installed.package.unwrap();
    assert!(record.facets.has_ap_services());
    let export = record
        .facets
        .ap_services()
        .next()
        .and_then(ServicePackageExport::as_fileserver_export)
        .unwrap();
    assert_eq!(export.service_id, DESKTOP_SRV_HANDLE);
    assert_eq!(export.entrypoint, "fileservers/desktop/bin");
    assert!(!export.allow_network);
    assert!(export.network_domains.is_empty());
    assert_eq!(record.facets.manuals.len(), 1);
    assert_eq!(record.facets.manuals[0].skill_id, "desktop-setup");

    // 2. Stand up a real Unix domain socket mock `nsh-agent/0.3` server + `app.json`.
    let dir = tempfile::Builder::new()
        .prefix("alan-nsh-e2e-")
        .tempdir_in("/tmp")
        .unwrap();
    let canonical_dir = std::fs::canonicalize(dir.path()).unwrap();
    let socket_path = canonical_dir.join("control.sock");
    let app_json_path = canonical_dir.join("app.json");
    let listener = UnixListener::bind(&socket_path).unwrap();
    let manifest = NshAppDiscoveryManifest {
        app_id: "alan-gui".to_string(),
        protocol: "nsh-agent/0.3".to_string(),
        pid: std::process::id(),
        uid: current_uid().unwrap(),
        boot_id: Some("e2e-boot-1".to_string()),
        socket: socket_path.clone(),
        viewport_socket: None,
        started_at: Some(1_700_000_000),
    };
    std::fs::write(
        &app_json_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let nsh_server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let (read_half, mut write_half) = stream.into_split();
            let mut lines = BufReader::new(read_half).lines();
            if let Ok(Some(line)) = lines.next_line().await {
                let req: Value = serde_json::from_str(&line).unwrap();
                let id = req.get("id").cloned().unwrap_or(Value::Null);
                let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                let resp = match method {
                    "snapshot" => json!({
                        "id": id,
                        "ok": true,
                        "result": {
                            "protocol": "nsh-agent/0.3",
                            "components": [
                                {
                                    "ref": "alan.composer.submit",
                                    "role": "button",
                                    "label": "Send",
                                    "enabled": true,
                                    "actions": ["press"]
                                }
                            ]
                        }
                    }),
                    "act" => json!({
                        "id": id,
                        "ok": true,
                        "result": {
                            "ok": true,
                            "results": [{ "ok": true }],
                            "echo_params": req.get("params").cloned().unwrap_or(Value::Null)
                        }
                    }),
                    _ => json!({
                        "id": id,
                        "ok": false,
                        "error": { "code": "invalid-request", "message": "unknown method" }
                    }),
                };
                let mut wire = serde_json::to_vec(&resp).unwrap();
                wire.push(b'\n');
                let _ = write_half.write_all(&wire).await;
                let _ = write_half.flush().await;
            }
        }
    });

    // 3. Launch the real Seatbelt/sandbox-confined `alan __fileserver-desktop` subprocess via
    //    `FileserverManager` with `allow_local_unix_sockets = true` and prove it discovers
    //    and connects to the live Unix-socket `nsh-agent/0.3` server end-to-end.
    let srvfs = Arc::new(SrvFs::new());
    let fs_manager = FileserverManager::new(packages.clone(), srvfs.clone());
    let alan_bin = std::fs::canonicalize(env!("CARGO_BIN_EXE_alan")).unwrap();
    let alan_bin_dir = alan_bin.parent().unwrap().to_path_buf();
    let grant = FileserverLaunchGrant::new("desktop-fileserver")
        .with_mount_access(Access::ReadWrite)
        .with_allow_local_unix_sockets(true)
        .with_host_mounts(vec![
            SandboxHostMount {
                namespace_path: PathBuf::from("/host/alan-bin"),
                host_path: alan_bin_dir,
                access: ReifiedMountAccess::ReadOnly,
            },
            SandboxHostMount {
                namespace_path: PathBuf::from("/host/desktop-nsh-0"),
                host_path: canonical_dir.clone(),
                access: ReifiedMountAccess::ReadOnly,
            },
        ])
        .with_runtime_env(std::collections::BTreeMap::from([
            ("ALAN_BIN".to_string(), alan_bin.display().to_string()),
            (
                "ALAN_DESKTOPFS_ALLOW_APPS".to_string(),
                "alan-gui".to_string(),
            ),
            (
                "ALAN_DESKTOPFS_NSH_DISCOVERY_DIRS".to_string(),
                canonical_dir.display().to_string(),
            ),
        ]));
    let started = fs_manager.start(grant).await.unwrap();
    assert_eq!(started.service_id, DESKTOP_SRV_HANDLE);
    assert_eq!(started.srv_path, "/srv/desktop");
    assert_eq!(started.mount_path, DESKTOP_MOUNT_PATH);
    assert!(started.running);

    let mut live_ns = Namespace::new();
    fs_manager
        .mount_into_namespace(DESKTOP_SRV_HANDLE, &mut live_ns, Access::ReadWrite)
        .await
        .unwrap();
    let live_shell = Shell::new(InProcessTransport::new(Arc::new(MountFs::new(live_ns))));
    let live_status: DesktopStatusSnapshot =
        serde_json::from_slice(&live_shell.cat("/mnt/desktop/status").await.unwrap()).unwrap();
    assert_eq!(live_status.allowlisted_apps, vec!["alan-gui"]);
    assert_eq!(live_status.nsh_bridges_discovered, vec!["alan-gui"]);
    assert!(live_status.overlay.click_through);
    assert!(!live_status.takeover.active);

    let live_meta: DesktopAppRecord = serde_json::from_slice(
        &live_shell
            .cat("/mnt/desktop/apps/alan-gui/meta.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(live_meta.driver, DesktopAppDriver::NshAgent);

    assert!(
        !live_status.secure_input_active,
        "confined desktop-fileserver unexpectedly reported secure_input_active (last_error={:?})",
        live_status.last_error
    );
    assert!(
        live_status.last_error.is_none(),
        "unexpected confined desktop-fileserver error: {:?}",
        live_status.last_error
    );

    let live_snap: DesktopSnapshot = serde_json::from_slice(
        &live_shell
            .cat("/mnt/desktop/apps/alan-gui/snapshot")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(live_snap.driver, DesktopAppDriver::NshAgent);
    assert_eq!(live_snap.elements.len(), 1);
    assert_eq!(live_snap.elements[0].ref_id, "alan.composer.submit");

    // Standalone headless `__fileserver-desktop` has no visible presence overlay renderer
    // connected yet, so actuation MUST fail closed rather than executing invisibly.
    let act_body = serde_json::to_vec(&json!({
        "action": "press",
        "target_ref": "alan.composer.submit"
    }))
    .unwrap();
    // A visible macOS authentication sheet preempts the renderer guard. Verify
    // the real renderer independently, then correlate any earlier denial with
    // the system surface actually visible before the write.
    #[cfg(target_os = "macos")]
    let auth_denials = {
        use alan_service_manager::desktopfs::{OverlayState, default_platform};
        let platform = default_platform();
        let error = platform
            .sync_overlay(&OverlayState {
                visible: true,
                ..Default::default()
            })
            .await
            .expect_err("standalone desktop must not render a presence overlay");
        assert_eq!(error.code, ErrorCode::NoAccess);
        assert!(error.message.contains("overlay"));
        platform
            .list_windows()
            .await
            .unwrap()
            .into_iter()
            .filter(|w| {
                w.visible
                    && matches!(
                        w.app_id.to_ascii_lowercase().as_str(),
                        "com.apple.coreservices.uiagent"
                            | "com.apple.securityagent"
                            | "com.apple.localauthenticationuiagent"
                            | "com.apple.coreauthentication"
                    )
            })
            .map(|w| {
                format!(
                    "actuation blocked while elevated OS auth prompt `{}` is visible",
                    w.app_id
                )
            })
            .collect::<Vec<_>>()
    };
    let act_err = live_shell
        .write("/mnt/desktop/apps/alan-gui/act", &act_body)
        .await
        .expect_err("standalone headless desktop-fileserver must fail closed without presence overlay renderer");
    assert!(
        matches!(act_err, ErrorCode::NoAccess | ErrorCode::Unsupported),
        "unexpected error without overlay renderer: {act_err:?}"
    );
    let live_receipt: DesktopActionReceipt = serde_json::from_slice(
        &live_shell
            .cat("/mnt/desktop/apps/alan-gui/act")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(live_receipt.outcome, DesktopActionOutcome::Denied);
    #[cfg(target_os = "macos")]
    let auth_blocked =
        act_err == ErrorCode::NoAccess && auth_denials.contains(&live_receipt.message);
    #[cfg(not(target_os = "macos"))]
    let auth_blocked = false;
    assert!(
        auth_blocked || live_receipt.message.contains("overlay"),
        "unexpected reason for denying headless actuation: {}",
        live_receipt.message
    );
    let post_act_status: DesktopStatusSnapshot =
        serde_json::from_slice(&live_shell.cat("/mnt/desktop/status").await.unwrap()).unwrap();
    assert!(!post_act_status.overlay.visible);
    assert_eq!(post_act_status.active_actuations, 0);
    fs_manager.stop(DESKTOP_SRV_HANDLE).await.unwrap();

    // 4. Deterministic framed aP wire round-trip (independent of host secure-input state)
    //    exercising UnixNshAgentBridge, allowlist denial, and Takeover halt.
    let platform = Arc::new(MemoryDesktopPlatform::new());
    let nsh_bridge = Arc::new(UnixNshAgentBridge::new(vec![canonical_dir]));
    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        nsh_bridge,
        DesktopFsConfig::new().with_allowlisted_apps(["alan-gui"]),
    ));

    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (server_read, server_write) = tokio::io::split(server_io);
    let (client_read, client_write) = tokio::io::split(client_io);

    let export_task = tokio::spawn(async move {
        let _ = serve_io(desktop, BufReader::new(server_read), server_write).await;
    });

    let imported = Arc::new(ImportedFileServer::new(
        BufReader::new(client_read),
        client_write,
    ));
    let mut ns = Namespace::new();
    ns.mount(
        DESKTOP_MOUNT_PATH,
        InProcessTransport::new(imported),
        Access::ReadWrite,
    );
    let shell = Shell::new(InProcessTransport::new(Arc::new(MountFs::new(ns))));

    let entries = shell.ls("/mnt/desktop").await.unwrap();
    assert_eq!(entries, vec!["status", "ctl", "windows", "screen", "apps"]);

    let snap: DesktopSnapshot = serde_json::from_slice(
        &shell
            .cat("/mnt/desktop/apps/alan-gui/snapshot")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(snap.driver, DesktopAppDriver::NshAgent);
    assert_eq!(snap.elements.len(), 1);
    assert_eq!(snap.elements[0].ref_id, "alan.composer.submit");
    assert_eq!(platform.accessibility_snapshot_calls(), 0);

    let act_body = serde_json::to_vec(&json!({
        "action": "press",
        "target_ref": "alan.composer.submit"
    }))
    .unwrap();
    shell
        .write("/mnt/desktop/apps/alan-gui/act", &act_body)
        .await
        .unwrap();
    let receipt: DesktopActionReceipt =
        serde_json::from_slice(&shell.cat("/mnt/desktop/apps/alan-gui/act").await.unwrap())
            .unwrap();
    assert_eq!(receipt.outcome, DesktopActionOutcome::Completed);
    assert_eq!(receipt.driver, DesktopAppDriver::NshAgent);

    assert_eq!(
        shell
            .cat("/mnt/desktop/apps/com.example.blocked/meta.json")
            .await
            .unwrap_err(),
        ErrorCode::NotFound
    );
    let after_blocked: DesktopStatusSnapshot =
        serde_json::from_slice(&shell.cat("/mnt/desktop/status").await.unwrap()).unwrap();
    assert!(
        after_blocked
            .last_error
            .as_deref()
            .is_some_and(|e| e.contains("not in explicit per-app allowlist")),
        "expected allowlist denial diagnostic in status: {after_blocked:?}"
    );

    shell
        .write("/mnt/desktop/ctl", b"takeover e2e halt\n")
        .await
        .unwrap();
    let status: DesktopStatusSnapshot =
        serde_json::from_slice(&shell.cat("/mnt/desktop/status").await.unwrap()).unwrap();
    assert!(status.takeover.active);
    assert_eq!(
        shell
            .write("/mnt/desktop/apps/alan-gui/act", &act_body)
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );

    drop(shell);
    nsh_server.abort();
    let _ = export_task.await;
}

#[tokio::test]
async fn desktop_fileserver_discovers_nsh_ui_sdk_app_json_manifest_without_uid_field() {
    let dir = tempfile::Builder::new()
        .prefix("alan-nsh-sdk-e2e-")
        .tempdir_in("/tmp")
        .unwrap();
    let canonical_dir = std::fs::canonicalize(dir.path()).unwrap();
    let socket_path = canonical_dir.join("control.sock");
    let listener = UnixListener::bind(&socket_path).unwrap();

    // `nsh-ui-sdk` format: `app` + `socketPath` + `instanceId`, omitting `uid`, `app_id`, and `socket`.
    std::fs::write(
        canonical_dir.join("app.json"),
        serde_json::to_vec_pretty(&json!({
            "protocol": "nsh-agent/0.3",
            "app": "slowpage",
            "pid": std::process::id(),
            "instanceId": "slowpage-inst-1",
            "socketPath": socket_path,
            "startedAtMs": 1_700_000_000_000u64,
            "capabilities": ["snapshot", "act"]
        }))
        .unwrap(),
    )
    .unwrap();

    let nsh_server = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read_half, mut write_half) = stream.into_split();
            let mut lines = BufReader::new(read_half).lines();
            if let Ok(Some(line)) = lines.next_line().await {
                let req: Value = serde_json::from_str(&line).unwrap();
                let resp = json!({
                    "id": req["id"],
                    "ok": true,
                    "result": {
                        "protocol": "nsh-agent/0.3",
                        "components": [
                            {
                                "ref": "slowpage.reader.next",
                                "role": "button",
                                "label": "Next Page",
                                "enabled": true,
                                "actions": ["press"]
                            }
                        ]
                    }
                });
                let mut wire = serde_json::to_vec(&resp).unwrap();
                wire.push(b'\n');
                let _ = write_half.write_all(&wire).await;
                let _ = write_half.flush().await;
            }
        }
    });

    let pkg_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../service-manager/packages/desktop-fileserver");
    let packages = PackageService::ephemeral().unwrap();
    let snapshot = PackageSnapshot::from_directory(&pkg_dir).unwrap();
    let installed = packages
        .execute(PackageCommand::Install {
            request_id: "install-desktop-sdk-e2e".to_string(),
            package_id: "desktop-fileserver".to_string(),
            snapshot,
        })
        .unwrap();
    assert!(installed.success, "{}", installed.message);

    let srvfs = Arc::new(SrvFs::new());
    let fs_manager = FileserverManager::new(packages, srvfs);
    let alan_bin = std::fs::canonicalize(env!("CARGO_BIN_EXE_alan")).unwrap();
    let alan_bin_dir = alan_bin.parent().unwrap().to_path_buf();
    let grant = FileserverLaunchGrant::new("desktop-fileserver")
        .with_mount_access(Access::ReadOnly)
        .with_allow_local_unix_sockets(true)
        .with_host_mounts(vec![
            SandboxHostMount {
                namespace_path: PathBuf::from("/host/alan-bin"),
                host_path: alan_bin_dir,
                access: ReifiedMountAccess::ReadOnly,
            },
            SandboxHostMount {
                namespace_path: PathBuf::from("/host/desktop-nsh-0"),
                host_path: canonical_dir.clone(),
                access: ReifiedMountAccess::ReadOnly,
            },
        ])
        .with_runtime_env(std::collections::BTreeMap::from([
            ("ALAN_BIN".to_string(), alan_bin.display().to_string()),
            (
                "ALAN_DESKTOPFS_ALLOW_APPS".to_string(),
                "slowpage".to_string(),
            ),
            (
                "ALAN_DESKTOPFS_NSH_DISCOVERY_DIRS".to_string(),
                canonical_dir.display().to_string(),
            ),
        ]));

    fs_manager.start(grant).await.unwrap();
    let mut ns = Namespace::new();
    fs_manager
        .mount_into_namespace(DESKTOP_SRV_HANDLE, &mut ns, Access::ReadOnly)
        .await
        .unwrap();
    let shell = Shell::new(InProcessTransport::new(Arc::new(MountFs::new(ns))));
    let snap: DesktopSnapshot = serde_json::from_slice(
        &shell
            .cat("/mnt/desktop/apps/slowpage/snapshot")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(snap.driver, DesktopAppDriver::NshAgent);
    assert_eq!(snap.elements.len(), 1);
    assert_eq!(snap.elements[0].ref_id, "slowpage.reader.next");

    fs_manager.stop(DESKTOP_SRV_HANDLE).await.unwrap();
    nsh_server.abort();
}
