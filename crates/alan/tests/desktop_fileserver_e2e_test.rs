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
    FileserverLaunchGrant, FileserverManager, PackageCommand, PackageExportKind, PackageService,
    PackageSnapshot,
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
    assert_eq!(record.export_kind, PackageExportKind::Fileserver);
    let export = record.fileserver_export.as_ref().unwrap();
    assert_eq!(export.service_id, DESKTOP_SRV_HANDLE);
    assert_eq!(export.entrypoint, "fileservers/desktop/bin");
    assert!(!export.allow_network);
    assert!(export.network_domains.is_empty());
    assert_eq!(record.exports.len(), 1);
    assert_eq!(record.exports[0].skill_id, "desktop-setup");

    // 1b. Launch the real `alan __fileserver-desktop` binary via `FileserverManager`
    //     and confirm `/srv/desktop` -> `/mnt/desktop` serves `/mnt/desktop/status` cleanly.
    let srvfs = Arc::new(SrvFs::new());
    let fs_manager = FileserverManager::new(packages.clone(), srvfs.clone());
    let alan_bin = std::fs::canonicalize(env!("CARGO_BIN_EXE_alan")).unwrap();
    let alan_bin_dir = alan_bin.parent().unwrap().to_path_buf();
    let grant = FileserverLaunchGrant::new("desktop-fileserver")
        .with_mount_access(Access::ReadOnly)
        .with_host_mounts(vec![SandboxHostMount {
            namespace_path: PathBuf::from("/host/alan-bin"),
            host_path: alan_bin_dir,
            access: ReifiedMountAccess::ReadOnly,
        }])
        .with_runtime_env(std::collections::BTreeMap::from([
            ("ALAN_BIN".to_string(), alan_bin.display().to_string()),
            (
                "ALAN_DESKTOPFS_ALLOW_APPS".to_string(),
                "com.apple.TextEdit".to_string(),
            ),
        ]));
    let started = fs_manager.start(grant).await.unwrap();
    assert_eq!(started.service_id, DESKTOP_SRV_HANDLE);
    assert_eq!(started.srv_path, "/srv/desktop");
    assert_eq!(started.mount_path, DESKTOP_MOUNT_PATH);
    assert!(started.running);

    let mut live_ns = Namespace::new();
    fs_manager
        .mount_into_namespace(DESKTOP_SRV_HANDLE, &mut live_ns, Access::ReadOnly)
        .await
        .unwrap();
    let live_shell = Shell::new(InProcessTransport::new(Arc::new(MountFs::new(live_ns))));
    let live_status: DesktopStatusSnapshot =
        serde_json::from_slice(&live_shell.cat("/mnt/desktop/status").await.unwrap()).unwrap();
    assert_eq!(live_status.allowlisted_apps, vec!["com.apple.textedit"]);
    assert!(live_status.overlay.click_through);
    assert!(!live_status.takeover.active);
    fs_manager.stop(DESKTOP_SRV_HANDLE).await.unwrap();

    // 2. Stand up a real Unix domain socket mock `nsh-agent/0.3` server + `app.json`.
    let dir = tempfile::Builder::new()
        .prefix("alan-nsh-e2e-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket_path = dir.path().join("control.sock");
    let app_json_path = dir.path().join("app.json");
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

    // 3. Wire DesktopFs over framed aP stdio duplex pipes -> ImportedFileServer -> MountFs -> Shell.
    let platform = Arc::new(MemoryDesktopPlatform::new());
    let nsh_bridge = Arc::new(UnixNshAgentBridge::new(vec![dir.path().to_path_buf()]));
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

    let meta: DesktopAppRecord = serde_json::from_slice(
        &shell
            .cat("/mnt/desktop/apps/alan-gui/meta.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(meta.driver, DesktopAppDriver::NshAgent);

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

    // Unallowlisted app fails closed across framed aP wire (MountFs union walk reports NotFound
    // while DesktopFs records the explicit allowlist denial in /mnt/desktop/status).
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

    // Takeover via /mnt/desktop/ctl halts further actuation immediately.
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
