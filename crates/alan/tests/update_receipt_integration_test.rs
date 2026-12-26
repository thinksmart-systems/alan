#![allow(clippy::expect_used, reason = "integration test helpers")]
#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone)]
struct MockResponse {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

struct MockHttpServer {
    addr: std::net::SocketAddr,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
}

impl MockHttpServer {
    async fn start(routes: HashMap<String, MockResponse>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let routes = Arc::new(routes);
        let (tx, mut rx) = tokio::sync::oneshot::channel::<()>();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    accepted = listener.accept() => {
                        let Ok((mut socket, _)) = accepted else { break };
                        let routes = Arc::clone(&routes);
                        tokio::spawn(async move {
                            let mut buf = Vec::with_capacity(2048);
                            let mut chunk = [0u8; 1024];
                            loop {
                                match socket.read(&mut chunk).await {
                                    Ok(0) | Err(_) => return,
                                    Ok(n) => {
                                        buf.extend_from_slice(&chunk[..n]);
                                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                                            break;
                                        }
                                    }
                                }
                            }
                            let req = String::from_utf8_lossy(&buf);
                            let path = req
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("/")
                                .to_string();
                            let resp = routes.get(&path).cloned().unwrap_or(MockResponse {
                                status: 404,
                                content_type: "text/plain",
                                body: b"not found".to_vec(),
                            });
                            let reason = if resp.status == 200 { "OK" } else { "Not Found" };
                            let header = format!(
                                "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                resp.status,
                                resp.content_type,
                                resp.body.len()
                            );
                            let _ = socket.write_all(header.as_bytes()).await;
                            let _ = socket.write_all(&resp.body).await;
                        });
                    }
                }
            }
        });

        Self {
            addr,
            shutdown: Some(tx),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn current_target() -> &'static str {
    alan::cli::update::semver::target_triple_for(std::env::consts::OS, std::env::consts::ARCH)
        .unwrap()
}

fn updater_dir_for_home(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Alan/System Store/services/updater")
    } else {
        home.join("data/Alan/System Store/services/updater")
    }
}

fn build_tar_gz(alan_bytes: &[u8]) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let stage = dir.path().join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let alan_path = stage.join("alan");
    std::fs::write(&alan_path, alan_bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&alan_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(stage.join("manifest.json"), br#"{"product":"alan-cli"}"#).unwrap();
    let archive = dir.path().join("release.tar.gz");
    let out = Command::new("tar")
        .args(["-czf"])
        .arg(&archive)
        .args(["-C"])
        .arg(&stage)
        .arg(".")
        .output()
        .unwrap();
    assert!(out.status.success());
    std::fs::read(&archive).unwrap()
}

fn build_app_zip(plist_version: &str) -> Vec<u8> {
    let temp = tempfile::tempdir().unwrap();
    let stage = temp.path().join("src");
    let app = stage.join("Alan.app");
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    std::fs::create_dir_all(app.join("Contents/Resources/bin")).unwrap();
    std::fs::write(app.join("Contents/MacOS/Alan"), b"#!/bin/sh\necho gui\n").unwrap();
    std::fs::write(
        app.join("Contents/Resources/bin/alan"),
        b"#!/bin/sh\necho cli\n",
    )
    .unwrap();
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>CFBundleIdentifier</key>\n  <string>systems.thinksmart.alan</string>\n  <key>CFBundleShortVersionString</key>\n  <string>{plist_version}</string>\n</dict></plist>\n"
    );
    std::fs::write(app.join("Contents/Info.plist"), plist).unwrap();
    let zip_path = temp.path().join("Alan.zip");
    let out = Command::new("python3")
        .arg("-c")
        .arg(
            r#"
import os, sys, zipfile
stage_dir, zip_out = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(zip_out, "w", compression=zipfile.ZIP_DEFLATED) as zf:
    for root, _, files in os.walk(stage_dir):
        for fn in files:
            full = os.path.join(root, fn)
            rel = os.path.relpath(full, stage_dir)
            info = zipfile.ZipInfo(rel)
            info.external_attr = (0o100755 << 16) if fn.lower() == "alan" else (0o100644 << 16)
            with open(full, "rb") as f:
                zf.writestr(info, f.read())
"#,
        )
        .arg(&stage)
        .arg(&zip_path)
        .output()
        .unwrap();
    assert!(out.status.success());
    std::fs::read(&zip_path).unwrap()
}

fn run_alan_update(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_alan"))
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env_remove("ALAN_INSTALL_CHANNEL")
        .env_remove("ALAN_CHANNEL")
        .env_remove("ALAN_MANIFEST_URL")
        .env_remove("ALAN_RELEASE_MANIFEST_URL")
        .env_remove("ALAN_RELEASE_BASE_URL")
        .arg("update")
        .args(args)
        .output()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_beta_receipt_enables_switch_to_older_stable_and_persists_new_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let install_dir = temp.path().join("bin");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&install_dir).unwrap();

    let exe_bytes = std::fs::read(env!("CARGO_BIN_EXE_alan")).unwrap();
    let exe_sha = sha256_hex(&exe_bytes);
    let base_ver = env!("ALAN_VERSION")
        .split(['-', '+'])
        .next()
        .unwrap_or("0.1.0");
    let beta_ver = format!("{base_ver}-beta.20261226.400");

    // Seed a legacy install-receipt.json WITHOUT `commit` (only `binary_sha256`).
    let updater_dir = updater_dir_for_home(&home);
    std::fs::create_dir_all(&updater_dir).unwrap();
    std::fs::write(
        updater_dir.join("install-receipt.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "schema_version": 1,
            "version": beta_ver,
            "channel": "beta",
            "tag": "beta",
            "binary_sha256": exe_sha,
        }))
        .unwrap(),
    )
    .unwrap();

    // `alan update channel --json` recovers beta provenance from legacy receipt via sha256(current_exe).
    let show = run_alan_update(&home, &["channel", "--json"]);
    assert!(
        show.status.success(),
        "{}",
        String::from_utf8_lossy(&show.stderr)
    );
    let show_json: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(show_json["channel"], "beta");
    assert_eq!(show_json["binary_channel"], "beta");
    assert_eq!(show_json["binary_version"], beta_ver);
    assert_eq!(show_json["switch_pending"], false);

    // Switching configured channel to stable marks switch_pending=true.
    let set_stable = run_alan_update(&home, &["channel", "stable", "--json"]);
    assert!(set_stable.status.success());
    let set_json: serde_json::Value = serde_json::from_slice(&set_stable.stdout).unwrap();
    assert_eq!(set_json["channel"], "stable");
    assert_eq!(set_json["binary_channel"], "beta");
    assert_eq!(set_json["switch_pending"], true);

    // Prepare owned CLI and mock server serving an OLDER stable release (0.0.1 < current base).
    let old_cli = b"#!/bin/sh\necho current\n";
    std::fs::write(install_dir.join("alan"), old_cli).unwrap();
    std::fs::write(
        install_dir.join(".alan-cli-manifest"),
        format!("alan|{}\n", sha256_hex(old_cli)),
    )
    .unwrap();

    let stable_bin = b"#!/bin/sh\necho stable-0.0.1\n";
    let stable_archive = build_tar_gz(stable_bin);
    let stable_sha = sha256_hex(&stable_archive);
    let target = current_target();
    let asset = format!("alan-0.0.1-{target}.tar.gz");
    let payload_server = MockHttpServer::start(HashMap::from([(
        format!("/{asset}"),
        MockResponse {
            status: 200,
            content_type: "application/gzip",
            body: stable_archive.clone(),
        },
    )]))
    .await;
    let manifest_body = serde_json::to_vec(&serde_json::json!({
        "schema_version": 1,
        "product": "alan",
        "channel": "stable",
        "version": "0.0.1",
        "tag": "v0.0.1",
        "commit": "1111111",
        "targets": {
            target: {
                "asset": asset,
                "url": payload_server.url(&format!("/{asset}")),
                "sha256": stable_sha,
                "size": stable_archive.len(),
                "signed": false,
                "notarized": false,
            }
        }
    }))
    .unwrap();
    let manifest_server = MockHttpServer::start(HashMap::from([(
        "/latest.json".to_string(),
        MockResponse {
            status: 200,
            content_type: "application/json",
            body: manifest_body,
        },
    )]))
    .await;

    // `--check` reports channel_switch rather than refusing downgrade to 0.0.1.
    let install_dir_str = install_dir.to_str().unwrap().to_string();
    let manifest_url = manifest_server.url("/latest.json");
    let home_clone = home.clone();
    let check_out = tokio::task::spawn_blocking(move || {
        run_alan_update(
            &home_clone,
            &[
                "--check",
                "--json",
                "--no-app",
                "--install-dir",
                &install_dir_str,
                "--manifest-url",
                &manifest_url,
            ],
        )
    })
    .await
    .unwrap();
    assert!(
        check_out.status.success(),
        "{}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    let check_json: serde_json::Value = serde_json::from_slice(&check_out.stdout).unwrap();
    assert_eq!(check_json["status"], "channel_switch");
    assert_eq!(check_json["channel"], "stable");
    assert_eq!(check_json["previous_channel"], "beta");
    assert_eq!(check_json["target_version"], "0.0.1");

    // Applying the switch installs 0.0.1 and updates install-receipt.json atomically.
    let install_dir_str = install_dir.to_str().unwrap().to_string();
    let manifest_url = manifest_server.url("/latest.json");
    let home_clone = home.clone();
    let apply_out = tokio::task::spawn_blocking(move || {
        run_alan_update(
            &home_clone,
            &[
                "--json",
                "--no-app",
                "--install-dir",
                &install_dir_str,
                "--manifest-url",
                &manifest_url,
            ],
        )
    })
    .await
    .unwrap();
    assert!(
        apply_out.status.success(),
        "{}",
        String::from_utf8_lossy(&apply_out.stderr)
    );
    let updated_receipt: serde_json::Value =
        serde_json::from_slice(&std::fs::read(updater_dir.join("install-receipt.json")).unwrap())
            .unwrap();
    assert_eq!(updated_receipt["version"], "0.0.1");
    assert_eq!(updated_receipt["channel"], "stable");
    assert_eq!(updated_receipt["tag"], "v0.0.1");
    assert_eq!(updated_receipt["commit"], "1111111");
    assert_eq!(updated_receipt["binary_sha256"], sha256_hex(stable_bin));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn channel_neutral_beta_app_bundle_installs_and_records_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let install_dir = temp.path().join("bin");
    let app_dir = temp.path().join("Apps");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&install_dir).unwrap();
    std::fs::create_dir_all(&app_dir).unwrap();

    let beta_ver = "99.0.0-beta.20261226.400";
    // Info.plist uses channel-neutral base SemVer "99.0.0", NOT "99.0.0-beta...".
    let app_zip = build_app_zip("99.0.0");
    let target = current_target();
    let app_asset = format!("Alan-{beta_ver}-{target}.zip");
    let cli_asset = format!("alan-{beta_ver}-{target}.tar.gz");

    let payload_server = MockHttpServer::start(HashMap::from([(
        format!("/{app_asset}"),
        MockResponse {
            status: 200,
            content_type: "application/zip",
            body: app_zip.clone(),
        },
    )]))
    .await;
    let manifest_body = serde_json::to_vec(&serde_json::json!({
        "schema_version": 1,
        "product": "alan",
        "channel": "beta",
        "version": beta_ver,
        "tag": "beta",
        "commit": "abcdef1",
        "targets": {
            target: {
                "asset": cli_asset,
                "url": payload_server.url(&format!("/{cli_asset}")),
                "sha256": "a".repeat(64),
                "size": 100,
                "signed": false,
                "notarized": false,
            }
        },
        "apps": {
            target: {
                "asset": app_asset,
                "url": payload_server.url(&format!("/{app_asset}")),
                "sha256": sha256_hex(&app_zip),
                "size": app_zip.len(),
                "signed": false,
                "notarized": false,
            }
        }
    }))
    .unwrap();
    let manifest_server = MockHttpServer::start(HashMap::from([(
        "/beta.json".to_string(),
        MockResponse {
            status: 200,
            content_type: "application/json",
            body: manifest_body,
        },
    )]))
    .await;

    let install_dir_str = install_dir.to_str().unwrap().to_string();
    let app_dir_str = app_dir.to_str().unwrap().to_string();
    let manifest_url = manifest_server.url("/beta.json");
    let home_clone = home.clone();
    let out = tokio::task::spawn_blocking(move || {
        run_alan_update(
            &home_clone,
            &[
                "--channel",
                "beta",
                "--json",
                "--install-dir",
                &install_dir_str,
                "--app-dir",
                &app_dir_str,
                "--manifest-url",
                &manifest_url,
            ],
        )
    })
    .await
    .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["updated"], true);
    assert_eq!(report["app_updated"], true);
    assert!(app_dir.join("Alan.app/Contents/MacOS/Alan").exists());

    let receipt_path = updater_dir_for_home(&home).join("install-receipt.json");
    let receipt: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
    assert_eq!(receipt["version"], beta_ver);
    assert_eq!(receipt["channel"], "beta");
    assert_eq!(receipt["commit"], "abcdef1");
    assert_eq!(
        receipt["app_bundle_path"],
        std::fs::canonicalize(app_dir.join("Alan.app"))
            .unwrap()
            .display()
            .to_string()
    );
    let app_receipt_path = updater_dir_for_home(&home).join("app-install-receipt.json");
    let app_receipt: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&app_receipt_path).unwrap()).unwrap();
    assert_eq!(app_receipt["version"], beta_ver);
    assert_eq!(app_receipt["channel"], "beta");
    assert_eq!(app_receipt["commit"], "abcdef1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standalone_force_preserves_newer_app_and_no_app_then_app_updates_beta_bundle() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let install_dir = temp.path().join("bin");
    let app_dir = temp.path().join("Apps");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&install_dir).unwrap();
    std::fs::create_dir_all(&app_dir).unwrap();

    let target = current_target();
    let current_ver = env!("ALAN_VERSION");
    let cli_tar = build_tar_gz(b"#!/bin/sh\necho refreshed-standalone-cli\n");
    let cli_asset = format!("alan-{current_ver}-{target}.tar.gz");
    let newer_app_dir = app_dir.join("Alan.app");
    std::fs::create_dir_all(newer_app_dir.join("Contents/MacOS")).unwrap();
    std::fs::create_dir_all(newer_app_dir.join("Contents/Resources/bin")).unwrap();
    std::fs::write(
        newer_app_dir.join("Contents/MacOS/Alan"),
        b"#!/bin/sh\necho newer-app\n",
    )
    .unwrap();
    std::fs::write(
        newer_app_dir.join("Contents/Resources/bin/alan"),
        b"#!/bin/sh\necho newer-bundled-cli\n",
    )
    .unwrap();
    std::fs::write(
        newer_app_dir.join("Contents/Info.plist"),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>CFBundleIdentifier</key>\n  <string>systems.thinksmart.alan</string>\n  <key>CFBundleShortVersionString</key>\n  <string>99.9.0</string>\n</dict></plist>\n",
    )
    .unwrap();

    let beta_ver = format!("{current_ver}-beta.20261226.401");
    let beta_app_zip = build_app_zip(current_ver);
    let beta_app_asset = format!("Alan-{beta_ver}-{target}.zip");
    let beta_cli_asset = format!("alan-{beta_ver}-{target}.tar.gz");

    let payload_server = MockHttpServer::start(HashMap::from([
        (
            format!("/{cli_asset}"),
            MockResponse {
                status: 200,
                content_type: "application/gzip",
                body: cli_tar.clone(),
            },
        ),
        (
            format!("/{beta_app_asset}"),
            MockResponse {
                status: 200,
                content_type: "application/zip",
                body: beta_app_zip.clone(),
            },
        ),
    ]))
    .await;

    let stable_manifest = serde_json::to_vec(&serde_json::json!({
        "schema_version": 1,
        "product": "alan",
        "channel": "stable",
        "version": current_ver,
        "tag": format!("v{current_ver}"),
        "commit": "1111111",
        "targets": {
            target: {
                "asset": cli_asset,
                "url": payload_server.url(&format!("/{cli_asset}")),
                "sha256": sha256_hex(&cli_tar),
                "size": cli_tar.len(),
                "signed": false,
                "notarized": false,
            }
        },
        "apps": {
            target: {
                "asset": format!("Alan-{current_ver}-{target}.zip"),
                "url": payload_server.url("/unused-older-app.zip"),
                "sha256": "e".repeat(64),
                "size": 100,
                "signed": false,
                "notarized": false,
            }
        }
    }))
    .unwrap();
    let beta_manifest = serde_json::to_vec(&serde_json::json!({
        "schema_version": 1,
        "product": "alan",
        "channel": "beta",
        "version": beta_ver,
        "tag": "beta",
        "commit": "2222222",
        "targets": {
            target: {
                "asset": beta_cli_asset,
                "url": payload_server.url(&format!("/{cli_asset}")),
                "sha256": sha256_hex(&cli_tar),
                "size": cli_tar.len(),
                "signed": false,
                "notarized": false,
            }
        },
        "apps": {
            target: {
                "asset": beta_app_asset,
                "url": payload_server.url(&format!("/{beta_app_asset}")),
                "sha256": sha256_hex(&beta_app_zip),
                "size": beta_app_zip.len(),
                "signed": false,
                "notarized": false,
            }
        }
    }))
    .unwrap();

    let manifest_server = MockHttpServer::start(HashMap::from([
        (
            "/stable.json".to_string(),
            MockResponse {
                status: 200,
                content_type: "application/json",
                body: stable_manifest,
            },
        ),
        (
            "/beta.json".to_string(),
            MockResponse {
                status: 200,
                content_type: "application/json",
                body: beta_manifest,
            },
        ),
    ]))
    .await;

    // 1. Standalone `--force` (without `--version`) leaves newer Alan.app (99.9.0) untouched.
    let install_dir_str = install_dir.to_str().unwrap().to_string();
    let app_dir_str = app_dir.to_str().unwrap().to_string();
    let stable_url = manifest_server.url("/stable.json");
    let home_1 = home.clone();
    let out_force = tokio::task::spawn_blocking(move || {
        run_alan_update(
            &home_1,
            &[
                "--force",
                "--json",
                "--install-dir",
                &install_dir_str,
                "--app-dir",
                &app_dir_str,
                "--manifest-url",
                &stable_url,
            ],
        )
    })
    .await
    .unwrap();
    assert!(
        out_force.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_force.stderr)
    );
    let force_report: serde_json::Value = serde_json::from_slice(&out_force.stdout).unwrap();
    assert_eq!(force_report["app_updated"], false);
    assert!(
        std::fs::read_to_string(newer_app_dir.join("Contents/Info.plist"))
            .unwrap()
            .contains("99.9.0")
    );

    // 2. Replace Alan.app with an older channel-neutral beta bundle (Info.plist=current_ver,
    // CFBundleVersion=400, AlanBuildCommit=1111111) while standalone CLI receipt already matches
    // beta .401 (simulating a prior `--no-app` CLI update). Running `--app --channel beta` must
    // still upgrade Alan.app independently of standalone CLI freshness.
    std::fs::write(
        newer_app_dir.join("Contents/Info.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>CFBundleIdentifier</key>\n  <string>systems.thinksmart.alan</string>\n  <key>CFBundleShortVersionString</key>\n  <string>{current_ver}</string>\n  <key>CFBundleVersion</key>\n  <string>400</string>\n  <key>AlanBuildCommit</key>\n  <string>1111111</string>\n</dict></plist>\n"
        ),
    )
    .unwrap();
    let updater_dir = updater_dir_for_home(&home);
    std::fs::create_dir_all(&updater_dir).unwrap();
    let exe_sha = sha256_hex(&std::fs::read(env!("CARGO_BIN_EXE_alan")).unwrap());
    std::fs::write(
        updater_dir.join("install-receipt.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "schema_version": 1,
            "version": beta_ver,
            "channel": "beta",
            "tag": "beta",
            "binary_sha256": exe_sha,
            "cli_path": install_dir.join("alan").display().to_string(),
        }))
        .unwrap(),
    )
    .unwrap();

    let install_dir_str = install_dir.to_str().unwrap().to_string();
    let app_dir_str = app_dir.to_str().unwrap().to_string();
    let beta_url = manifest_server.url("/beta.json");
    let home_2 = home.clone();
    let out_app = tokio::task::spawn_blocking(move || {
        run_alan_update(
            &home_2,
            &[
                "--app",
                "--channel",
                "beta",
                "--json",
                "--install-dir",
                &install_dir_str,
                "--app-dir",
                &app_dir_str,
                "--manifest-url",
                &beta_url,
            ],
        )
    })
    .await
    .unwrap();
    assert!(
        out_app.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_app.stderr)
    );
    let app_report: serde_json::Value = serde_json::from_slice(&out_app.stdout).unwrap();
    assert_eq!(app_report["updated"], true);
    assert_eq!(app_report["app_updated"], true);
    let app_receipt: serde_json::Value = serde_json::from_slice(
        &std::fs::read(updater_dir.join("app-install-receipt.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(app_receipt["version"], beta_ver);
    assert_eq!(app_receipt["commit"], "2222222");

    // 3. Manually dragged channel-neutral beta Alan.app on the same base version (no receipts,
    // AlanBuildCommit=1111111) vs promoted Stable on the same base version at commit 2222222
    // must still upgrade Alan.app without requiring `--force`.
    std::fs::remove_file(updater_dir.join("install-receipt.json")).unwrap();
    std::fs::remove_file(updater_dir.join("app-install-receipt.json")).unwrap();
    std::fs::write(
        newer_app_dir.join("Contents/Info.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>CFBundleIdentifier</key>\n  <string>systems.thinksmart.alan</string>\n  <key>CFBundleShortVersionString</key>\n  <string>{current_ver}</string>\n  <key>CFBundleVersion</key>\n  <string>400</string>\n  <key>AlanBuildCommit</key>\n  <string>1111111</string>\n</dict></plist>\n"
        ),
    )
    .unwrap();

    let promoted_stable_app_asset = format!("Alan-{current_ver}-{target}.zip");
    let promoted_stable_manifest = serde_json::to_vec(&serde_json::json!({
        "schema_version": 1,
        "product": "alan",
        "channel": "stable",
        "version": current_ver,
        "tag": format!("v{current_ver}"),
        "commit": "2222222",
        "targets": {
            target: {
                "asset": cli_asset,
                "url": payload_server.url(&format!("/{cli_asset}")),
                "sha256": sha256_hex(&cli_tar),
                "size": cli_tar.len(),
                "signed": false,
                "notarized": false,
            }
        },
        "apps": {
            target: {
                "asset": promoted_stable_app_asset,
                "url": payload_server.url(&format!("/{beta_app_asset}")),
                "sha256": sha256_hex(&beta_app_zip),
                "size": beta_app_zip.len(),
                "signed": false,
                "notarized": false,
            }
        }
    }))
    .unwrap();
    let promoted_server = MockHttpServer::start(HashMap::from([(
        "/stable-promoted.json".to_string(),
        MockResponse {
            status: 200,
            content_type: "application/json",
            body: promoted_stable_manifest,
        },
    )]))
    .await;

    let install_dir_str = install_dir.to_str().unwrap().to_string();
    let app_dir_str = app_dir.to_str().unwrap().to_string();
    let promoted_url = promoted_server.url("/stable-promoted.json");
    let home_3 = home.clone();
    let out_promoted = tokio::task::spawn_blocking(move || {
        run_alan_update(
            &home_3,
            &[
                "--channel",
                "stable",
                "--json",
                "--install-dir",
                &install_dir_str,
                "--app-dir",
                &app_dir_str,
                "--manifest-url",
                &promoted_url,
            ],
        )
    })
    .await
    .unwrap();
    assert!(
        out_promoted.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_promoted.stderr)
    );
    let promoted_report: serde_json::Value = serde_json::from_slice(&out_promoted.stdout).unwrap();
    assert_eq!(promoted_report["updated"], true);
    assert_eq!(promoted_report["app_updated"], true);
    let promoted_app_receipt: serde_json::Value = serde_json::from_slice(
        &std::fs::read(updater_dir.join("app-install-receipt.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(promoted_app_receipt["version"], current_ver);
    assert_eq!(promoted_app_receipt["channel"], "stable");
    assert_eq!(promoted_app_receipt["commit"], "2222222");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn receiptless_beta_returns_to_older_stable_via_channel_json_or_sibling_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let install_dir = temp.path().join("bin");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&install_dir).unwrap();

    let target = current_target();
    let older_stable = "0.0.1";
    let older_tar = build_tar_gz(b"#!/bin/sh\necho older-stable-bin\n");
    let older_asset = format!("alan-{older_stable}-{target}.tar.gz");
    let payload_server = MockHttpServer::start(HashMap::from([(
        format!("/{older_asset}"),
        MockResponse {
            status: 200,
            content_type: "application/gzip",
            body: older_tar.clone(),
        },
    )]))
    .await;
    let manifest_body = serde_json::to_vec(&serde_json::json!({
        "schema_version": 1,
        "product": "alan",
        "channel": "stable",
        "version": older_stable,
        "tag": format!("v{older_stable}"),
        "commit": "1111111",
        "targets": {
            target: {
                "asset": older_asset,
                "url": payload_server.url(&format!("/{older_asset}")),
                "sha256": sha256_hex(&older_tar),
                "size": older_tar.len(),
                "signed": false,
                "notarized": false,
            }
        }
    }))
    .unwrap();
    let manifest_server = MockHttpServer::start(HashMap::from([(
        "/stable.json".to_string(),
        MockResponse {
            status: 200,
            content_type: "application/json",
            body: manifest_body,
        },
    )]))
    .await;
    let manifest_url = manifest_server.url("/stable.json");

    // 1. Genuine Stable without receipt or beta channel.json still refuses downgrade to 0.0.1.
    let home_1 = home.clone();
    let bin_1 = install_dir.to_str().unwrap().to_string();
    let url_1 = manifest_url.clone();
    let refused = tokio::task::spawn_blocking(move || {
        run_alan_update(
            &home_1,
            &[
                "--channel",
                "stable",
                "--no-app",
                "--install-dir",
                &bin_1,
                "--manifest-url",
                &url_1,
            ],
        )
    })
    .await
    .unwrap();
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("downgrade"),
        "stderr={}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // 2. Legacy updater path: channel.json = beta (NO install-receipt.json) switches back to 0.0.1.
    let updater_dir = updater_dir_for_home(&home);
    std::fs::create_dir_all(&updater_dir).unwrap();
    std::fs::write(
        updater_dir.join("channel.json"),
        b"{\"channel\":\"beta\"}\n",
    )
    .unwrap();
    let home_2 = home.clone();
    let bin_2 = install_dir.to_str().unwrap().to_string();
    let url_2 = manifest_url.clone();
    let via_channel_json = tokio::task::spawn_blocking(move || {
        run_alan_update(
            &home_2,
            &[
                "--channel",
                "stable",
                "--no-app",
                "--json",
                "--install-dir",
                &bin_2,
                "--manifest-url",
                &url_2,
            ],
        )
    })
    .await
    .unwrap();
    assert!(
        via_channel_json.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&via_channel_json.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&via_channel_json.stdout).unwrap();
    assert_eq!(report["updated"], true);
    assert_eq!(report["previous_channel"], "beta");
    assert_eq!(report["channel"], "stable");

    // 3. Manual tarball extract: copy binary + verified sibling manifest.json (channel=beta),
    // with fresh HOME (no receipt, no channel.json), and verify `--channel stable --check` allows switch.
    let manual_dir = temp.path().join("manual-extract");
    let fresh_home = temp.path().join("fresh-home");
    std::fs::create_dir_all(&manual_dir).unwrap();
    std::fs::create_dir_all(&fresh_home).unwrap();
    let copied_bin = manual_dir.join("alan");
    std::fs::copy(env!("CARGO_BIN_EXE_alan"), &copied_bin).unwrap();
    let copied_sha = sha256_hex(&std::fs::read(&copied_bin).unwrap());
    let current_ver = env!("ALAN_VERSION");
    std::fs::write(
        manual_dir.join("manifest.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "product": "alan-cli",
            "version": format!("{current_ver}-beta.20261226.400"),
            "channel": "beta",
            "target": target,
            "binaries": ["alan"],
            "binary_sha256": copied_sha,
        }))
        .unwrap(),
    )
    .unwrap();
    let bin_3 = temp.path().join("manual-target-bin");
    std::fs::create_dir_all(&bin_3).unwrap();
    let bin_3_str = bin_3.to_str().unwrap().to_string();
    let url_3 = manifest_url.clone();
    let via_sibling = tokio::task::spawn_blocking(move || {
        let mut cmd = Command::new(&copied_bin);
        cmd.args([
            "update",
            "--channel",
            "stable",
            "--no-app",
            "--check",
            "--json",
            "--install-dir",
            &bin_3_str,
            "--manifest-url",
            &url_3,
        ])
        .env("HOME", &fresh_home)
        .env("XDG_DATA_HOME", fresh_home.join(".local/share"))
        .env_remove("ALAN_CHANNEL")
        .env_remove("ALAN_MANIFEST_URL")
        .env_remove("ALAN_RELEASE_MANIFEST_URL")
        .env_remove("ALAN_RELEASE_BASE_URL");
        cmd.output().expect("run copied alan binary")
    })
    .await
    .unwrap();
    assert!(
        via_sibling.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&via_sibling.stderr)
    );
    let sibling_report: serde_json::Value = serde_json::from_slice(&via_sibling.stdout).unwrap();
    assert_eq!(sibling_report["status"], "channel_switch");
    assert_eq!(sibling_report["previous_channel"], "beta");
    assert_eq!(sibling_report["channel"], "stable");
}
