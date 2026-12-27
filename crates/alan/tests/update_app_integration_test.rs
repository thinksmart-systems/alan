#![allow(clippy::expect_used, reason = "integration test helpers")]
#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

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
    addr: SocketAddr,
    cli_hits: Arc<AtomicUsize>,
    app_hits: Arc<AtomicUsize>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
}

impl MockHttpServer {
    async fn start(routes: HashMap<String, MockResponse>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock TcpListener");
        let addr = listener.local_addr().expect("local addr");
        let routes = Arc::new(routes);
        let cli_hits = Arc::new(AtomicUsize::new(0));
        let app_hits = Arc::new(AtomicUsize::new(0));
        let cli_hits_bg = Arc::clone(&cli_hits);
        let app_hits_bg = Arc::clone(&app_hits);
        let (tx, mut rx) = tokio::sync::oneshot::channel::<()>();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    accepted = listener.accept() => {
                        let Ok((mut socket, _)) = accepted else { break };
                        let routes = Arc::clone(&routes);
                        let cli_hits = Arc::clone(&cli_hits_bg);
                        let app_hits = Arc::clone(&app_hits_bg);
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
                            if path.ends_with(".tar.gz") {
                                cli_hits.fetch_add(1, Ordering::SeqCst);
                            } else if path.ends_with(".zip") {
                                app_hits.fetch_add(1, Ordering::SeqCst);
                            }
                            let resp = routes.get(&path).cloned().unwrap_or(MockResponse {
                                status: 404,
                                content_type: "text/plain",
                                body: b"not found".to_vec(),
                            });
                            let reason = match resp.status {
                                200 => "OK",
                                404 => "Not Found",
                                _ => "Error",
                            };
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
            cli_hits,
            app_hits,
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
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn current_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        (os, arch) => panic!("unsupported test platform {os}/{arch}"),
    }
}

fn build_stub_tar_gz(binary_bytes: &[u8]) -> Vec<u8> {
    let mut tar_bytes = Vec::new();
    let mut header = [0u8; 512];
    let name = b"./alan";
    header[..name.len()].copy_from_slice(name);
    header[100..108].copy_from_slice(b"0000755\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    let size_field = format!("{:011o}\0", binary_bytes.len());
    header[124..136].copy_from_slice(size_field.as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    header[148..156].copy_from_slice(b"        ");
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let checksum: u32 = header.iter().map(|b| u32::from(*b)).sum();
    header[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
    tar_bytes.extend_from_slice(&header);
    tar_bytes.extend_from_slice(binary_bytes);
    let rem = binary_bytes.len() % 512;
    if rem != 0 {
        tar_bytes.extend(std::iter::repeat_n(0u8, 512 - rem));
    }
    tar_bytes.extend(std::iter::repeat_n(0u8, 1024));

    let mut gzip = Command::new("gzip")
        .arg("-c")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn gzip");
    gzip.stdin
        .as_mut()
        .expect("gzip stdin")
        .write_all(&tar_bytes)
        .expect("write tar");
    let out = gzip.wait_with_output().expect("wait gzip");
    assert!(out.status.success());
    out.stdout
}

fn build_app_zip(version: &str, bundle_id: &str, extra_unsafe_entry: Option<&str>) -> Vec<u8> {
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
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>CFBundleIdentifier</key>\n  <string>{bundle_id}</string>\n  <key>CFBundleShortVersionString</key>\n  <string>{version}</string>\n</dict></plist>\n"
    );
    std::fs::write(app.join("Contents/Info.plist"), plist).unwrap();
    let zip_path = temp.path().join("Alan.zip");
    let out = Command::new("python3")
        .arg("-c")
        .arg(
            r#"
import os, sys, zipfile
stage_dir, zip_out, extra = sys.argv[1], sys.argv[2], sys.argv[3]
with zipfile.ZipFile(zip_out, "w", compression=zipfile.ZIP_DEFLATED) as zf:
    for root, _, files in os.walk(stage_dir):
        for fn in files:
            full = os.path.join(root, fn)
            rel = os.path.relpath(full, stage_dir)
            info = zipfile.ZipInfo(rel)
            info.external_attr = (0o100755 << 16) if fn.lower() == "alan" else (0o100644 << 16)
            with open(full, "rb") as f:
                zf.writestr(info, f.read())
    if extra:
        zf.writestr(extra, b"evil")
"#,
        )
        .arg(&stage)
        .arg(&zip_path)
        .arg(extra_unsafe_entry.unwrap_or(""))
        .output()
        .expect("build zip with python3");
    assert!(
        out.status.success(),
        "zip helper failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::read(&zip_path).unwrap()
}

fn manifest_json_with_app(
    version: &str,
    cli_url: &str,
    cli_sha: &str,
    cli_size: usize,
    app_spec: Option<(&str, &str, &str, usize)>,
) -> Vec<u8> {
    let target = current_target();
    let target_obj = serde_json::json!({
        "asset": format!("alan-{version}-{target}.tar.gz"),
        "url": cli_url,
        "sha256": cli_sha,
        "size": cli_size,
        "signed": false,
        "notarized": false,
    });
    let mut doc = serde_json::json!({
        "schema_version": 1,
        "product": "alan",
        "channel": "stable",
        "version": version,
        "tag": format!("v{version}"),
        "targets": {
            target: target_obj
        }
    });
    if let Some((asset, url, sha, size)) = app_spec {
        doc["apps"] = serde_json::json!({
            target: {
                "asset": asset,
                "url": url,
                "sha256": sha,
                "size": size,
                "signed": false,
                "notarized": false,
            }
        });
    }
    serde_json::to_vec(&doc).unwrap()
}

fn install_owned_cli(bin_dir: &Path, payload: &[u8]) {
    std::fs::create_dir_all(bin_dir).unwrap();
    let bin = bin_dir.join("alan");
    std::fs::write(&bin, payload).unwrap();
    std::fs::write(
        bin_dir.join(".alan-cli-manifest"),
        format!("alan|{}\n", sha256_hex(payload)),
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn alan_update_installs_and_updates_app_bundle_alongside_cli() {
    let current_ver = env!("ALAN_VERSION");
    let newer_ver = "99.0.0";
    let cli_bytes = build_stub_tar_gz(b"#!/bin/sh\necho updated-cli\n");
    let app_zip = build_app_zip(newer_ver, "systems.thinksmart.alan", None);
    let cli_asset = format!("alan-{newer_ver}-{}.tar.gz", current_target());
    let app_asset = format!("Alan-{newer_ver}-{}.zip", current_target());
    let same_app_zip = build_app_zip(current_ver, "systems.thinksmart.alan", None);
    let same_app_asset = format!("Alan-{current_ver}-{}.zip", current_target());
    let bad_zip = build_app_zip(current_ver, "systems.thinksmart.alan", Some("../escape"));

    let temp = tempfile::tempdir().unwrap();
    let bin_dir = temp.path().join("bin");
    let app_dir = temp.path().join("Apps");
    install_owned_cli(&bin_dir, b"old-alan");
    std::fs::create_dir_all(&app_dir).unwrap();

    let payload_server = MockHttpServer::start(HashMap::from([
        (
            format!("/{cli_asset}"),
            MockResponse {
                status: 200,
                content_type: "application/gzip",
                body: cli_bytes.clone(),
            },
        ),
        (
            format!("/{app_asset}"),
            MockResponse {
                status: 200,
                content_type: "application/zip",
                body: app_zip.clone(),
            },
        ),
        (
            format!("/{same_app_asset}"),
            MockResponse {
                status: 200,
                content_type: "application/zip",
                body: same_app_zip.clone(),
            },
        ),
        (
            "/bad.zip".into(),
            MockResponse {
                status: 200,
                content_type: "application/zip",
                body: bad_zip.clone(),
            },
        ),
    ]))
    .await;

    let manifest_server = MockHttpServer::start(HashMap::from([
        (
            "/latest.json".into(),
            MockResponse {
                status: 200,
                content_type: "application/json",
                body: manifest_json_with_app(
                    newer_ver,
                    &payload_server.url(&format!("/{cli_asset}")),
                    &sha256_hex(&cli_bytes),
                    cli_bytes.len(),
                    Some((
                        &app_asset,
                        &payload_server.url(&format!("/{app_asset}")),
                        &sha256_hex(&app_zip),
                        app_zip.len(),
                    )),
                ),
            },
        ),
        (
            "/same.json".into(),
            MockResponse {
                status: 200,
                content_type: "application/json",
                body: manifest_json_with_app(
                    current_ver,
                    &payload_server.url(&format!("/{cli_asset}")),
                    &sha256_hex(&cli_bytes),
                    cli_bytes.len(),
                    Some((
                        &same_app_asset,
                        &payload_server.url(&format!("/{same_app_asset}")),
                        &sha256_hex(&same_app_zip),
                        same_app_zip.len(),
                    )),
                ),
            },
        ),
        (
            "/no-app.json".into(),
            MockResponse {
                status: 200,
                content_type: "application/json",
                body: manifest_json_with_app(
                    newer_ver,
                    &payload_server.url(&format!("/{cli_asset}")),
                    &sha256_hex(&cli_bytes),
                    cli_bytes.len(),
                    None,
                ),
            },
        ),
        (
            "/bad-zip.json".into(),
            MockResponse {
                status: 200,
                content_type: "application/json",
                body: manifest_json_with_app(
                    current_ver,
                    &payload_server.url(&format!("/{cli_asset}")),
                    &sha256_hex(&cli_bytes),
                    cli_bytes.len(),
                    Some((
                        &same_app_asset,
                        &payload_server.url("/bad.zip"),
                        &sha256_hex(&bad_zip),
                        bad_zip.len(),
                    )),
                ),
            },
        ),
    ]))
    .await;

    let exe = env!("CARGO_BIN_EXE_alan");

    // 1. `--no-app` updates only CLI and leaves Alan.app absent.
    let out_no_app = tokio::process::Command::new(exe)
        .args([
            "update",
            "--json",
            "--no-app",
            "--install-dir",
            bin_dir.to_str().unwrap(),
            "--app-dir",
            app_dir.to_str().unwrap(),
            "--manifest-url",
            &manifest_server.url("/latest.json"),
        ])
        .output()
        .await
        .unwrap();
    assert!(out_no_app.status.success(), "{out_no_app:?}");
    assert!(!String::from_utf8_lossy(&out_no_app.stderr).contains("update_stage"));
    let json_no_app: serde_json::Value = serde_json::from_slice(&out_no_app.stdout).unwrap();
    assert_eq!(json_no_app["updated"], true);
    assert!(json_no_app.get("app_updated").is_none());
    assert!(!app_dir.join("Alan.app").exists());
    assert_eq!(payload_server.cli_hits.load(Ordering::SeqCst), 1);
    assert_eq!(payload_server.app_hits.load(Ordering::SeqCst), 0);

    // 2. Same CLI version, missing Alan.app -> installs Alan.app WITHOUT re-downloading CLI.
    let out_same = tokio::process::Command::new(exe)
        .args([
            "update",
            "--json",
            "--install-dir",
            bin_dir.to_str().unwrap(),
            "--app-dir",
            app_dir.to_str().unwrap(),
            "--manifest-url",
            &manifest_server.url("/same.json"),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out_same.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_same.stderr)
    );
    let json_same: serde_json::Value = serde_json::from_slice(&out_same.stdout).unwrap();
    assert_eq!(json_same["updated"], true);
    assert_eq!(json_same["cli_updated"], false);
    assert_eq!(json_same["app_updated"], true);
    assert!(app_dir.join("Alan.app/Contents/MacOS/Alan").exists());
    assert!(
        app_dir
            .join("Alan.app/Contents/Resources/bin/alan")
            .exists()
    );
    let link_meta = std::fs::symlink_metadata(bin_dir.join("alan")).unwrap();
    assert!(link_meta.file_type().is_symlink());
    assert_eq!(
        std::fs::canonicalize(std::fs::read_link(bin_dir.join("alan")).unwrap()).unwrap(),
        std::fs::canonicalize(app_dir.join("Alan.app/Contents/Resources/bin/alan")).unwrap()
    );
    assert!(!bin_dir.join(".alan-cli-manifest").exists());
    assert_eq!(payload_server.cli_hits.load(Ordering::SeqCst), 1);
    assert_eq!(payload_server.app_hits.load(Ordering::SeqCst), 1);

    // 3. Running again on same.json now reports up_to_date with zero downloads.
    let out_idle = tokio::process::Command::new(exe)
        .args([
            "update",
            "--json",
            "--install-dir",
            bin_dir.to_str().unwrap(),
            "--app-dir",
            app_dir.to_str().unwrap(),
            "--manifest-url",
            &manifest_server.url("/same.json"),
        ])
        .output()
        .await
        .unwrap();
    assert!(out_idle.status.success());
    let json_idle: serde_json::Value = serde_json::from_slice(&out_idle.stdout).unwrap();
    assert_eq!(json_idle["status"], "up_to_date");
    assert_eq!(json_idle["updated"], false);
    assert_eq!(json_idle["app_updated"], false);
    assert_eq!(payload_server.cli_hits.load(Ordering::SeqCst), 1);
    assert_eq!(payload_server.app_hits.load(Ordering::SeqCst), 1);

    // 4. Unsafe app zip traversal fails closed (--force forces check of bad zip) without clobbering existing Alan.app
    //    and without downloading the standalone CLI tarball.
    let out_bad = tokio::process::Command::new(exe)
        .args([
            "update",
            "--force",
            "--install-dir",
            bin_dir.to_str().unwrap(),
            "--app-dir",
            app_dir.to_str().unwrap(),
            "--manifest-url",
            &manifest_server.url("/bad-zip.json"),
        ])
        .output()
        .await
        .unwrap();
    assert!(!out_bad.status.success());
    let plist_after =
        std::fs::read_to_string(app_dir.join("Alan.app/Contents/Info.plist")).unwrap();
    assert!(plist_after.contains(current_ver));
    assert_eq!(payload_server.cli_hits.load(Ordering::SeqCst), 1);

    // 5. `--app` fails clearly when manifest lacks an app bundle for the target.
    let out_missing = tokio::process::Command::new(exe)
        .args([
            "update",
            "--app",
            "--install-dir",
            bin_dir.to_str().unwrap(),
            "--app-dir",
            app_dir.to_str().unwrap(),
            "--manifest-url",
            &manifest_server.url("/no-app.json"),
        ])
        .output()
        .await
        .unwrap();
    assert!(!out_missing.status.success());
    let stderr_missing = String::from_utf8_lossy(&out_missing.stderr);
    assert!(stderr_missing.contains("Alan.app"), "{stderr_missing}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn alan_update_single_bundle_upgrade_catch_up_and_foreign_symlink_guards() {
    let newer_ver = "99.0.0";
    let next_ver = "100.0.0";
    let cli_bytes = build_stub_tar_gz(b"#!/bin/sh\necho standalone-cli-100\n");
    let app_zip = build_app_zip(newer_ver, "systems.thinksmart.alan", None);
    let cli_asset = format!("alan-{next_ver}-{}.tar.gz", current_target());
    let app_asset = format!("Alan-{newer_ver}-{}.zip", current_target());

    let payload_server = MockHttpServer::start(HashMap::from([
        (
            format!("/{cli_asset}"),
            MockResponse {
                status: 200,
                content_type: "application/gzip",
                body: cli_bytes.clone(),
            },
        ),
        (
            format!("/{app_asset}"),
            MockResponse {
                status: 200,
                content_type: "application/zip",
                body: app_zip.clone(),
            },
        ),
    ]))
    .await;

    let manifest_server = MockHttpServer::start(HashMap::from([
        (
            "/latest.json".into(),
            MockResponse {
                status: 200,
                content_type: "application/json",
                body: manifest_json_with_app(
                    newer_ver,
                    &payload_server.url(&format!("/{cli_asset}")),
                    &sha256_hex(&cli_bytes),
                    cli_bytes.len(),
                    Some((
                        &app_asset,
                        &payload_server.url(&format!("/{app_asset}")),
                        &sha256_hex(&app_zip),
                        app_zip.len(),
                    )),
                ),
            },
        ),
        (
            "/next.json".into(),
            MockResponse {
                status: 200,
                content_type: "application/json",
                body: manifest_json_with_app(
                    next_ver,
                    &payload_server.url(&format!("/{cli_asset}")),
                    &sha256_hex(&cli_bytes),
                    cli_bytes.len(),
                    None,
                ),
            },
        ),
    ]))
    .await;

    let exe = env!("CARGO_BIN_EXE_alan");

    // 1. Full upgrade from standalone CLI downloads ONLY .zip and migrates CLI to symlink.
    let temp = tempfile::tempdir().unwrap();
    let bin_dir = temp.path().join("bin");
    let app_dir = temp.path().join("Apps");
    install_owned_cli(&bin_dir, b"old-alan");
    std::fs::create_dir_all(&app_dir).unwrap();

    let out_upgrade = tokio::process::Command::new(exe)
        .env("ALAN_UPDATE_PROGRESS", "jsonl")
        .args([
            "update",
            "--json",
            "--install-dir",
            bin_dir.to_str().unwrap(),
            "--app-dir",
            app_dir.to_str().unwrap(),
            "--manifest-url",
            &manifest_server.url("/latest.json"),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out_upgrade.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_upgrade.stderr)
    );
    let events: Vec<serde_json::Value> = String::from_utf8_lossy(&out_upgrade.stderr)
        .lines()
        .filter_map(|s| serde_json::from_str(s).ok())
        .collect();
    assert_eq!(events[0]["update_stage"], "check");
    let downloads: Vec<_> = events
        .iter()
        .filter(|e| e["update_stage"] == "download")
        .collect();
    assert_eq!(downloads[0]["bytes"], 0);
    let last = downloads.last().unwrap();
    assert_eq!(last["bytes"], last["total"]);
    assert!(last["bytes"].as_u64().unwrap() > 0);
    let verify = events
        .iter()
        .position(|e| e["update_stage"] == "verify")
        .unwrap();
    assert_eq!(events[verify + 1]["update_stage"], "install");
    assert_eq!(events.last().unwrap()["update_stage"], "install");
    let json_upgrade: serde_json::Value = serde_json::from_slice(&out_upgrade.stdout).unwrap();
    assert_eq!(json_upgrade["updated"], true);
    assert_eq!(json_upgrade["cli_updated"], true);
    assert_eq!(json_upgrade["app_updated"], true);
    assert_eq!(payload_server.cli_hits.load(Ordering::SeqCst), 0);
    assert_eq!(payload_server.app_hits.load(Ordering::SeqCst), 1);
    assert!(
        std::fs::symlink_metadata(bin_dir.join("alan"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(!bin_dir.join(".alan-cli-manifest").exists());

    // 2. Switching back via `--no-app` over an Alan-owned symlink succeeds without `--force`
    //    and writes a regular file + `.alan-cli-manifest`.
    let out_back = tokio::process::Command::new(exe)
        .args([
            "update",
            "--json",
            "--no-app",
            "--install-dir",
            bin_dir.to_str().unwrap(),
            "--app-dir",
            app_dir.to_str().unwrap(),
            "--manifest-url",
            &manifest_server.url("/next.json"),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out_back.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_back.stderr)
    );
    let json_back: serde_json::Value = serde_json::from_slice(&out_back.stdout).unwrap();
    assert_eq!(json_back["updated"], true);
    assert_eq!(payload_server.cli_hits.load(Ordering::SeqCst), 1);
    assert!(
        !std::fs::symlink_metadata(bin_dir.join("alan"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(bin_dir.join(".alan-cli-manifest").exists());

    // 3. Catch-up CLI: Alan.app already at newer_ver, standalone bin_dir/alan at current_ver ->
    //    downloads ZERO archives and links bin_dir/alan -> Alan.app/Contents/Resources/bin/alan.
    let catchup_bin = temp.path().join("catchup-bin");
    install_owned_cli(&catchup_bin, b"old-catchup");
    let out_catchup = tokio::process::Command::new(exe)
        .args([
            "update",
            "--json",
            "--install-dir",
            catchup_bin.to_str().unwrap(),
            "--app-dir",
            app_dir.to_str().unwrap(),
            "--manifest-url",
            &manifest_server.url("/latest.json"),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out_catchup.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_catchup.stderr)
    );
    let json_catchup: serde_json::Value = serde_json::from_slice(&out_catchup.stdout).unwrap();
    assert_eq!(json_catchup["updated"], true);
    assert_eq!(json_catchup["cli_updated"], true);
    assert_eq!(json_catchup["app_updated"], false);
    assert_eq!(payload_server.cli_hits.load(Ordering::SeqCst), 1);
    assert_eq!(payload_server.app_hits.load(Ordering::SeqCst), 1);
    assert!(
        std::fs::symlink_metadata(catchup_bin.join("alan"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(!catchup_bin.join(".alan-cli-manifest").exists());

    // 4. Foreign symlink at bin_dir/alan is refused BEFORE downloading .zip.
    let foreign_bin = temp.path().join("foreign-bin");
    let foreign_apps = temp.path().join("foreign-apps");
    std::fs::create_dir_all(&foreign_bin).unwrap();
    std::fs::create_dir_all(&foreign_apps).unwrap();
    let foreign_target = temp.path().join("some-other-tool");
    std::fs::write(&foreign_target, b"#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&foreign_target, foreign_bin.join("alan")).unwrap();

    let out_foreign = tokio::process::Command::new(exe)
        .args([
            "update",
            "--install-dir",
            foreign_bin.to_str().unwrap(),
            "--app-dir",
            foreign_apps.to_str().unwrap(),
            "--manifest-url",
            &manifest_server.url("/latest.json"),
        ])
        .output()
        .await
        .unwrap();
    assert!(!out_foreign.status.success());
    assert_eq!(payload_server.app_hits.load(Ordering::SeqCst), 1);
    assert!(!foreign_apps.join("Alan.app").exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn alan_update_no_app_opt_out_works_when_invoked_through_cli_symlink_without_install_dir() {
    use std::os::unix::fs::PermissionsExt;

    let current_ver = env!("ALAN_VERSION");
    let exe = env!("CARGO_BIN_EXE_alan");
    let cli_bytes = build_stub_tar_gz(b"#!/bin/sh\necho standalone-opt-out\n");
    let cli_asset = format!("alan-{current_ver}-{}.tar.gz", current_target());

    let payload_server = MockHttpServer::start(HashMap::from([(
        format!("/{cli_asset}"),
        MockResponse {
            status: 200,
            content_type: "application/gzip",
            body: cli_bytes.clone(),
        },
    )]))
    .await;

    let manifest_server = MockHttpServer::start(HashMap::from([(
        "/same.json".into(),
        MockResponse {
            status: 200,
            content_type: "application/json",
            body: manifest_json_with_app(
                current_ver,
                &payload_server.url(&format!("/{cli_asset}")),
                &sha256_hex(&cli_bytes),
                cli_bytes.len(),
                None,
            ),
        },
    )]))
    .await;

    let temp = tempfile::tempdir().unwrap();
    let apps_dir = temp.path().join("Apps");
    let app = apps_dir.join("Alan.app");
    let bundled_bin_dir = app.join("Contents/Resources/bin");
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    std::fs::create_dir_all(&bundled_bin_dir).unwrap();
    std::fs::write(app.join("Contents/MacOS/Alan"), b"#!/bin/sh\necho gui\n").unwrap();
    let bundled_cli = bundled_bin_dir.join("alan");
    std::fs::copy(exe, &bundled_cli).unwrap();
    std::fs::set_permissions(&bundled_cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>CFBundleIdentifier</key>\n  <string>systems.thinksmart.alan</string>\n  <key>CFBundleShortVersionString</key>\n  <string>{current_ver}</string>\n</dict></plist>\n"
    );
    std::fs::write(app.join("Contents/Info.plist"), plist).unwrap();

    let local_bin = temp.path().join("local_bin");
    std::fs::create_dir_all(&local_bin).unwrap();
    let symlink_cli = local_bin.join("alan");
    std::os::unix::fs::symlink(&bundled_cli, &symlink_cli).unwrap();

    // A. Invoked via the symlink path with `--no-app` (no `--install-dir`).
    let out_flag = tokio::process::Command::new(&symlink_cli)
        .args([
            "update",
            "--json",
            "--no-app",
            "--manifest-url",
            &manifest_server.url("/same.json"),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out_flag.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_flag.stderr)
    );
    let json_flag: serde_json::Value = serde_json::from_slice(&out_flag.stdout).unwrap();
    assert_eq!(json_flag["updated"], true);
    assert_eq!(payload_server.cli_hits.load(Ordering::SeqCst), 1);
    assert_eq!(payload_server.app_hits.load(Ordering::SeqCst), 0);
    assert!(
        !std::fs::symlink_metadata(&symlink_cli)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(local_bin.join(".alan-cli-manifest").exists());
    assert!(bundled_cli.exists());

    // B. Invoked via bare `alan` on PATH with `ALAN_NO_APP=1` (no `--install-dir`).
    std::fs::remove_file(&symlink_cli).unwrap();
    std::fs::remove_file(local_bin.join(".alan-cli-manifest")).unwrap();
    std::os::unix::fs::symlink(&bundled_cli, &symlink_cli).unwrap();
    let existing_path = std::env::var_os("PATH").unwrap_or_default();
    let mut path_parts = vec![local_bin.clone()];
    path_parts.extend(std::env::split_paths(&existing_path));
    let test_path = std::env::join_paths(path_parts).unwrap();

    let out_env = tokio::process::Command::new("alan")
        .env("PATH", &test_path)
        .env("ALAN_NO_APP", "1")
        .args([
            "update",
            "--json",
            "--manifest-url",
            &manifest_server.url("/same.json"),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out_env.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_env.stderr)
    );
    let json_env: serde_json::Value = serde_json::from_slice(&out_env.stdout).unwrap();
    assert_eq!(json_env["updated"], true);
    assert_eq!(payload_server.cli_hits.load(Ordering::SeqCst), 2);
    assert!(
        !std::fs::symlink_metadata(&symlink_cli)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(local_bin.join(".alan-cli-manifest").exists());

    // C. Direct bundle execution with `--no-app` and no `--install-dir` still fails closed.
    let out_direct = tokio::process::Command::new(&bundled_cli)
        .args([
            "update",
            "--no-app",
            "--manifest-url",
            &manifest_server.url("/same.json"),
        ])
        .output()
        .await
        .unwrap();
    assert!(!out_direct.status.success());
    let stderr_direct = String::from_utf8_lossy(&out_direct.stderr);
    assert!(stderr_direct.contains("--install-dir"), "{stderr_direct}");
}
