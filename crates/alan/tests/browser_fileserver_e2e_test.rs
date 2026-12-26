#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use alan::cli::q::{QAction, QArgs, run_with_service};
use alan_agent_engine::tools::{ReifiedMountAccess, SandboxHostMount, ToolRegistry};
use alan_agent_engine::{AgentProcessConfig, LlmClient};
use alan_ap::{ErrorCode, InProcessTransport};
use alan_kernel::{Access, LiveNamespace, MountFs, Namespace, SrvFs};
use alan_llm::MockLlmProvider;
use alan_service_manager::browserfs::{
    BROWSER_MOUNT_PATH, BROWSER_SRV_HANDLE, BROWSER_TAKEOVER_YIELD_KIND, BrowserActionReceipt,
    BrowserBackendKind, BrowserStatusSnapshot, BrowserTabEvent, BrowserTabMeta, TakeoverReason,
};
use alan_service_manager::{
    FileserverLaunchGrant, FileserverManager, PackageService, ProcessLaunchContext, ServiceManager,
    ServiceManagerConfig,
};
use alan_shell::Shell;
use base64::Engine;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

struct MockCdpTab {
    id: String,
    url: String,
    title: String,
    elements: Value,
    text: String,
}

async fn spawn_loopback_cdp_server(
    initial_tabs: Vec<MockCdpTab>,
) -> anyhow::Result<(String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let base_url = format!("http://{addr}");
    let tabs_bg = Arc::new(Mutex::new(initial_tabs));
    let next_bg = Arc::new(Mutex::new(1u64));
    let seen_ws_payloads = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_bg = seen_ws_payloads.clone();

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let tabs = tabs_bg.clone();
            let next_id = next_bg.clone();
            let seen = seen_bg.clone();
            tokio::spawn(async move {
                let mut peek = [0u8; 4096];
                let Ok(n) = stream.peek(&mut peek).await else {
                    return;
                };
                let head = String::from_utf8_lossy(&peek[..n]).to_string();
                if head.contains("Upgrade: websocket") || head.contains("upgrade: websocket") {
                    let target_id = head
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .and_then(|p| p.rsplit('/').next())
                        .unwrap_or("")
                        .to_string();
                    let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                        return;
                    };
                    while let Some(Ok(Message::Text(text))) = ws.next().await {
                        seen.lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(text.to_string());
                        let Ok(msg) = serde_json::from_str::<Value>(&text) else {
                            break;
                        };
                        let id = msg["id"].as_u64().unwrap_or(1);
                        let method = msg["method"].as_str().unwrap_or("");
                        let result = match method {
                            "Runtime.evaluate" => {
                                let expr = msg["params"]["expression"].as_str().unwrap_or("");
                                if expr.contains("page_text_excerpt") {
                                    let guard = tabs.lock().unwrap_or_else(|e| e.into_inner());
                                    if let Some(tab) = guard.iter().find(|t| t.id == target_id) {
                                        json!({
                                            "result": {
                                                "value": {
                                                    "url": tab.url,
                                                    "title": tab.title,
                                                    "elements": tab.elements,
                                                    "page_text_excerpt": tab.text,
                                                }
                                            }
                                        })
                                    } else {
                                        json!({"result": {"value": {"url": "", "title": "", "elements": [], "page_text_excerpt": ""}}})
                                    }
                                } else {
                                    json!({"result": {"value": {"ok": true}}})
                                }
                            }
                            "Page.captureScreenshot" => json!({
                                "data": base64::engine::general_purpose::STANDARD
                                    .encode([0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 7, 8])
                            }),
                            "Page.navigate" => {
                                if let Some(url) = msg["params"]["url"].as_str() {
                                    let mut guard = tabs.lock().unwrap_or_else(|e| e.into_inner());
                                    if let Some(tab) = guard.iter_mut().find(|t| t.id == target_id)
                                    {
                                        tab.url = url.to_string();
                                    }
                                }
                                json!({"frameId": "f1"})
                            }
                            _ => json!({}),
                        };
                        let reply = json!({ "id": id, "result": result }).to_string();
                        if ws.send(Message::Text(reply.into())).await.is_err() {
                            break;
                        }
                    }
                    return;
                }

                let mut buf = [0u8; 4096];
                let Ok(read_n) = stream.read(&mut buf).await else {
                    return;
                };
                let req = String::from_utf8_lossy(&buf[..read_n]).to_string();
                let first_line = req.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let _method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");

                let (status, body) = if let Some(raw_url) = path.strip_prefix("/json/new?") {
                    let decoded = percent_decode(raw_url);
                    let mut n_guard = next_id.lock().unwrap_or_else(|e| e.into_inner());
                    let tid = format!("iso-tab-{}", *n_guard);
                    *n_guard += 1;
                    let is_login = decoded.contains("/login");
                    let elements = if is_login {
                        json!([
                            {
                                "ref_id": "e1",
                                "role": "textbox",
                                "name": "Password",
                                "input_type": "password",
                                "autocomplete": "current-password",
                                "value": "[REDACTED]"
                            },
                            {
                                "ref_id": "e2",
                                "role": "button",
                                "name": "Sign In",
                                "input_type": "submit"
                            }
                        ])
                    } else {
                        json!([
                            {
                                "ref_id": "e1",
                                "role": "textbox",
                                "name": "Search",
                                "input_type": "text"
                            },
                            {
                                "ref_id": "e2",
                                "role": "button",
                                "name": "Submit Form",
                                "input_type": "submit"
                            }
                        ])
                    };
                    let tab = MockCdpTab {
                        id: tid.clone(),
                        url: decoded.clone(),
                        title: if is_login {
                            "Sign In".to_string()
                        } else {
                            "Docs Home".to_string()
                        },
                        elements,
                        text: format!("Loaded {decoded}"),
                    };
                    tabs.lock().unwrap_or_else(|e| e.into_inner()).push(tab);
                    (
                        "200 OK",
                        json!({
                            "id": tid,
                            "type": "page",
                            "title": if is_login { "Sign In" } else { "Docs Home" },
                            "url": decoded,
                            "webSocketDebuggerUrl": format!("ws://{addr}/devtools/page/{tid}")
                        })
                        .to_string(),
                    )
                } else if let Some(tid) = path.strip_prefix("/json/close/") {
                    let mut guard = tabs.lock().unwrap_or_else(|e| e.into_inner());
                    let before = guard.len();
                    guard.retain(|t| t.id != tid);
                    if guard.len() < before {
                        ("200 OK", "\"Target is closing\"".to_string())
                    } else {
                        ("404 Not Found", "\"Not Found\"".to_string())
                    }
                } else {
                    let guard = tabs.lock().unwrap_or_else(|e| e.into_inner());
                    let list: Vec<Value> = guard
                        .iter()
                        .map(|t| {
                            json!({
                                "id": t.id,
                                "type": "page",
                                "title": t.title,
                                "url": t.url,
                                "webSocketDebuggerUrl": format!("ws://{addr}/devtools/page/{}", t.id)
                            })
                        })
                        .collect();
                    ("200 OK", Value::Array(list).to_string())
                };

                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    Ok((base_url, seen_ws_payloads, handle))
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(val) = u8::from_str_radix(&raw[i + 1..i + 3], 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[tokio::test]
async fn q_install_browser_fileserver_confined_start_isolated_takeover_and_scoped_bridge_e2e() {
    let temp = tempfile::tempdir().unwrap();
    let pkg_store = temp.path().join("packages");
    let packages = PackageService::open(pkg_store.clone()).unwrap();
    let repo_packages =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../service-manager/packages");

    // 1. Install `browser-fileserver` via `alan q install` and inspect metadata.
    let out = run_with_service(
        &packages,
        QArgs {
            action: QAction::Install {
                name: None,
                catalog_only: false,
                allow_network: false,
                expected_tree_sha256: None,
                json: false,
                source: repo_packages
                    .join("browser-fileserver")
                    .to_string_lossy()
                    .into_owned(),
            },
        },
    )
    .await
    .unwrap();
    assert!(out.starts_with("installed browser-fileserver"), "{out}");

    let inspect_out = run_with_service(
        &packages,
        QArgs {
            action: QAction::Inspect {
                package_id: "browser-fileserver".to_string(),
                json: false,
            },
        },
    )
    .await
    .unwrap();
    assert!(inspect_out.contains("facets: "), "{inspect_out}");
    assert!(inspect_out.contains("fileserver"), "{inspect_out}");
    assert!(inspect_out.contains("service_id: browser"), "{inspect_out}");
    assert!(
        inspect_out.contains("srv_handle: /srv/browser"),
        "{inspect_out}"
    );
    assert!(
        inspect_out.contains("mount_path: /mnt/browser"),
        "{inspect_out}"
    );

    let record = packages.resolve("browser-fileserver").unwrap();
    assert!(record.facets.has_ap_services());

    // 2. Zero ambient authority at install time: booting ServiceManager does NOT start /srv/browser.
    let mut sm_cfg = ServiceManagerConfig::ephemeral(
        AgentProcessConfig::default(),
        ProcessLaunchContext::root(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    sm_cfg.package_store = Some(pkg_store.clone());
    let sm = ServiceManager::boot(sm_cfg).await.unwrap();
    let sm_shell = Shell::new(InProcessTransport::new(
        sm.local_entry().namespace_for_local_client(),
    ));
    let srv_entries = sm_shell.ls("/srv").await.unwrap();
    assert!(!srv_entries.contains(&BROWSER_SRV_HANDLE.to_string()));
    assert_eq!(
        sm_shell.ls(BROWSER_MOUNT_PATH).await,
        Err(ErrorCode::NotFound)
    );
    sm.shutdown().await.unwrap();

    // 3. Spin up loopback mock CDP endpoints (isolated + opt-in scoped primary bridge).
    let (iso_cdp_url, iso_ws_log, iso_handle) = spawn_loopback_cdp_server(vec![]).await.unwrap();
    let (primary_cdp_url, _primary_ws_log, primary_handle) = spawn_loopback_cdp_server(vec![
        MockCdpTab {
            id: "prim-approved".to_string(),
            url: "https://docs.example.com/ref".to_string(),
            title: "Approved Docs".to_string(),
            elements: json!([{"ref_id": "e1", "role": "button", "name": "Edit"}]),
            text: "Approved primary tab".to_string(),
        },
        MockCdpTab {
            id: "prim-private".to_string(),
            url: "https://mail.private.org/inbox".to_string(),
            title: "Private Mail".to_string(),
            elements: json!([]),
            text: "Must remain inaccessible".to_string(),
        },
    ])
    .await
    .unwrap();

    let profile_dir = temp.path().join("workstation-browser/profile");
    let downloads_dir = temp.path().join("workstation-browser/downloads");
    std::fs::create_dir_all(&profile_dir).unwrap();
    std::fs::create_dir_all(&downloads_dir).unwrap();
    std::fs::write(downloads_dir.join("export.txt"), b"staged-download-ok\n").unwrap();

    // 4. Start confined `browser-fileserver` via FileserverManager (`bin/browserfs` -> `alan __fileserver-browser`).
    let srvfs = Arc::new(SrvFs::new());
    let fs_manager = FileserverManager::new(packages.clone(), srvfs.clone());
    let mut runtime_env = BTreeMap::new();
    runtime_env.insert("ALAN_BIN".into(), env!("CARGO_BIN_EXE_alan").into());
    runtime_env.insert(
        "ALAN_BROWSERFS_PROFILE_DIR".into(),
        profile_dir.display().to_string(),
    );
    runtime_env.insert(
        "ALAN_BROWSERFS_DOWNLOADS_DIR".into(),
        downloads_dir.display().to_string(),
    );
    runtime_env.insert("ALAN_BROWSERFS_CDP_URL".into(), iso_cdp_url);
    runtime_env.insert("ALAN_BROWSERFS_PRIMARY_BRIDGE_ENABLED".into(), "1".into());
    runtime_env.insert("ALAN_BROWSERFS_PRIMARY_BRIDGE_URL".into(), primary_cdp_url);
    runtime_env.insert(
        "ALAN_BROWSERFS_PRIMARY_BRIDGE_DOMAINS".into(),
        "docs.example.com".into(),
    );

    let grant = FileserverLaunchGrant::new("browser-fileserver")
        .with_mount_access(Access::ReadWrite)
        .with_allow_network(true)
        .with_host_mounts(vec![
            SandboxHostMount {
                namespace_path: PathBuf::from("/host/browser-profile"),
                host_path: profile_dir.clone(),
                access: ReifiedMountAccess::ReadWrite,
            },
            SandboxHostMount {
                namespace_path: PathBuf::from("/host/browser-downloads"),
                host_path: downloads_dir.clone(),
                access: ReifiedMountAccess::ReadWrite,
            },
        ])
        .with_runtime_env(runtime_env);

    let status = fs_manager.start(grant).await.unwrap();
    assert!(status.running);
    assert_eq!(status.service_id, BROWSER_SRV_HANDLE);
    assert_eq!(status.mount_path, BROWSER_MOUNT_PATH);

    // 5. ReadOnly mount rejects writes to `ctl`.
    let ro_live = LiveNamespace::new(Namespace::new());
    fs_manager
        .mount_into_live_namespace(BROWSER_SRV_HANDLE, &ro_live, Access::ReadOnly)
        .await
        .unwrap();
    let ro_shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(ro_live),
    )));
    assert_eq!(
        ro_shell
            .write("/mnt/browser/ctl", b"open https://example.com")
            .await,
        Err(ErrorCode::NoAccess)
    );

    // 6. ReadWrite mount exercises isolated navigation, snapshot, login takeover without secret leak,
    //    downloads, and opt-in scoped primary bridge.
    let rw_live = LiveNamespace::new(Namespace::new());
    fs_manager
        .mount_into_live_namespace(BROWSER_SRV_HANDLE, &rw_live, Access::ReadWrite)
        .await
        .unwrap();
    let rw_shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(rw_live),
    )));

    rw_shell
        .write("/mnt/browser/ctl", b"open https://app.example.com/login")
        .await
        .unwrap();
    let snap = String::from_utf8(
        rw_shell
            .cat("/mnt/browser/tabs/iso-tab-1/snapshot.txt")
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(snap.contains("[e1] textbox \"Password\""));
    assert!(snap.contains("sensitive=login"));

    // Password typing fails closed into human takeover Yield without sending password over CDP.
    let act_err = rw_shell
        .write(
            "/mnt/browser/tabs/iso-tab-1/act",
            br#"{"action":"type","ref":"e1","text":"MyCardOrPassword#42"}"#,
        )
        .await;
    assert_eq!(act_err, Err(ErrorCode::NoAccess));
    assert!(
        !iso_ws_log
            .lock()
            .unwrap()
            .iter()
            .any(|m| m.contains("MyCardOrPassword#42")),
        "secret leaked over CDP WebSocket!"
    );

    let act_receipt: BrowserActionReceipt = serde_json::from_slice(
        &rw_shell
            .cat("/mnt/browser/tabs/iso-tab-1/act")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        act_receipt.error_code.as_deref(),
        Some("BROWSER_TAKEOVER_REQUIRED")
    );
    let yield_req = act_receipt.yield_request.unwrap();
    assert_eq!(yield_req.kind, BROWSER_TAKEOVER_YIELD_KIND);
    assert_eq!(yield_req.reason, TakeoverReason::Login);

    let events_raw = String::from_utf8(
        rw_shell
            .cat("/mnt/browser/tabs/iso-tab-1/events")
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(!events_raw.contains("MyCardOrPassword#42"));
    let parsed_events: Vec<BrowserTabEvent> = events_raw
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(parsed_events.iter().any(|e| e.kind == "takeover_requested"));

    // Screenshot blocked during takeover; untrusted agent CANNOT self-release over `/mnt/browser/ctl`
    // (neither bare `release` nor forged MAC) and MUST go through Host-authenticated release.
    assert_eq!(
        rw_shell
            .cat("/mnt/browser/tabs/iso-tab-1/screenshot.png")
            .await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        rw_shell
            .write("/mnt/browser/ctl", b"release iso-tab-1")
            .await,
        Err(ErrorCode::NoAccess)
    );
    let forged_release = format!("release iso-tab-1 {}\n", "0".repeat(64));
    assert_eq!(
        rw_shell
            .write("/mnt/browser/ctl", forged_release.as_bytes())
            .await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        rw_shell
            .cat("/mnt/browser/tabs/iso-tab-1/screenshot.png")
            .await,
        Err(ErrorCode::NoAccess)
    );
    fs_manager
        .release_browser_takeover("iso-tab-1")
        .await
        .expect("Host HMAC release_browser_takeover must unlock tab on confined subprocess");
    let png = rw_shell
        .cat("/mnt/browser/tabs/iso-tab-1/screenshot.png")
        .await
        .unwrap();
    assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));

    // Downloads staging dir works in isolated mode.
    assert_eq!(
        rw_shell
            .cat("/mnt/browser/downloads/export.txt")
            .await
            .unwrap(),
        b"staged-download-ok\n"
    );

    // High-impact submission on the real confined stdio subprocess fails closed until Host
    // authenticates single-action approval via `FileserverManager::confirm_browser_high_impact_yield`.
    rw_shell
        .write("/mnt/browser/ctl", b"open https://app.example.com/publish")
        .await
        .unwrap();
    assert_eq!(
        rw_shell
            .write("/mnt/browser/tabs/iso-tab-2/act", b"click e2")
            .await,
        Err(ErrorCode::NoAccess)
    );
    let hi_receipt: BrowserActionReceipt = serde_json::from_slice(
        &rw_shell
            .cat("/mnt/browser/tabs/iso-tab-2/act")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(hi_receipt.status, "confirmation_required");
    let hi_yield_id = hi_receipt
        .high_impact_yield
        .expect("confined subprocess must emit high_impact_yield")
        .yield_id;

    // Untrusted agent cannot self-approve over `/mnt/browser/ctl` with a forged MAC.
    let forged = format!("confirm_yield {hi_yield_id} approve {}\n", "0".repeat(64));
    assert_eq!(
        rw_shell.write("/mnt/browser/ctl", forged.as_bytes()).await,
        Err(ErrorCode::NoAccess)
    );

    // Host authenticates single-action confirmation via per-launch HMAC key on `FileserverManager`.
    fs_manager
        .confirm_browser_high_impact_yield(&hi_yield_id, true)
        .await
        .expect("Host HMAC confirmation should succeed on confined subprocess");
    // Replaying the consumed yield_id must fail closed.
    assert!(
        fs_manager
            .confirm_browser_high_impact_yield(&hi_yield_id, true)
            .await
            .is_err()
    );

    // Retrying the exact approved click now succeeds on the confined subprocess; a second click
    // without a fresh Host confirmation fails closed again.
    rw_shell
        .write("/mnt/browser/tabs/iso-tab-2/act", b"click e2")
        .await
        .expect("Host-confirmed high-impact submit must succeed on confined subprocess");
    let completed: BrowserActionReceipt = serde_json::from_slice(
        &rw_shell
            .cat("/mnt/browser/tabs/iso-tab-2/act")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(completed.status, "completed");
    assert_eq!(
        rw_shell
            .write("/mnt/browser/tabs/iso-tab-2/act", b"click e2")
            .await,
        Err(ErrorCode::NoAccess)
    );

    // Switch to opt-in scoped primary bridge: ONLY `docs.example.com` tab is visible with indicator!
    rw_shell
        .write("/mnt/browser/ctl", b"switch_backend primary_bridge")
        .await
        .unwrap();
    let bridge_status: BrowserStatusSnapshot =
        serde_json::from_slice(&rw_shell.cat("/mnt/browser/status").await.unwrap()).unwrap();
    assert_eq!(bridge_status.backend, BrowserBackendKind::PrimaryBridge);
    assert!(bridge_status.primary_bridge.indicator.visible);
    assert_eq!(
        rw_shell.ls("/mnt/browser/tabs").await.unwrap(),
        vec!["prim-approved"]
    );
    assert_eq!(
        rw_shell
            .cat("/mnt/browser/tabs/prim-private/snapshot.txt")
            .await,
        Err(ErrorCode::NotFound)
    );
    let prim_meta: BrowserTabMeta = serde_json::from_slice(
        &rw_shell
            .cat("/mnt/browser/tabs/prim-approved/meta.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(prim_meta.bridged);
    assert!(prim_meta.bridge_indicator.unwrap().visible);
    assert_eq!(
        rw_shell
            .write("/mnt/browser/tabs/prim-approved/act", b"click e1")
            .await,
        Err(ErrorCode::NoAccess)
    );

    fs_manager.stop_all().await.unwrap();
    iso_handle.abort();
    primary_handle.abort();
}

#[tokio::test]
async fn host_command_plane_and_cli_confirm_browser_yield_and_release_takeover_e2e() {
    use alan_os_host::{AlanOsHost, HostBootConfig, HostCommandPlane, HostEndpointPaths};

    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let repo_packages =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../service-manager/packages");

    let (iso_cdp_url, _iso_ws_log, iso_handle) = spawn_loopback_cdp_server(vec![]).await.unwrap();
    let profile_dir = temp.path().join("browser/profile");
    let downloads_dir = temp.path().join("browser/downloads");
    std::fs::create_dir_all(&profile_dir).unwrap();
    std::fs::create_dir_all(&downloads_dir).unwrap();

    let runtime_dir = temp.path().join("host-rt");
    let paths = HostEndpointPaths::from_runtime_dir(&runtime_dir).unwrap();
    let cfg = HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    let host = AlanOsHost::boot(cfg, paths.clone()).await.unwrap();
    let fs_manager = host.fileserver_manager();
    run_with_service(
        fs_manager.packages(),
        QArgs {
            action: QAction::Install {
                name: None,
                catalog_only: false,
                allow_network: false,
                expected_tree_sha256: None,
                json: false,
                source: repo_packages
                    .join("browser-fileserver")
                    .to_string_lossy()
                    .into_owned(),
            },
        },
    )
    .await
    .unwrap();

    let mut runtime_env = BTreeMap::new();
    runtime_env.insert("ALAN_BIN".into(), env!("CARGO_BIN_EXE_alan").into());
    runtime_env.insert(
        "ALAN_BROWSERFS_PROFILE_DIR".into(),
        profile_dir.display().to_string(),
    );
    runtime_env.insert(
        "ALAN_BROWSERFS_DOWNLOADS_DIR".into(),
        downloads_dir.display().to_string(),
    );
    runtime_env.insert("ALAN_BROWSERFS_CDP_URL".into(), iso_cdp_url);

    let grant = FileserverLaunchGrant::new("browser-fileserver")
        .with_mount_access(Access::ReadWrite)
        .with_allow_network(true)
        .with_host_mounts(vec![
            SandboxHostMount {
                namespace_path: PathBuf::from("/host/browser-profile"),
                host_path: profile_dir.clone(),
                access: ReifiedMountAccess::ReadWrite,
            },
            SandboxHostMount {
                namespace_path: PathBuf::from("/host/browser-downloads"),
                host_path: downloads_dir.clone(),
                access: ReifiedMountAccess::ReadWrite,
            },
        ])
        .with_runtime_env(runtime_env);

    fs_manager.start(grant).await.unwrap();
    let root_ns = host.live_namespace_for_pid(host.root_pid()).await.unwrap();
    fs_manager
        .mount_into_live_namespace(BROWSER_SRV_HANDLE, &root_ns, Access::ReadWrite)
        .await
        .unwrap();
    let rw_shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(root_ns),
    )));

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        host.serve_until(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });

    // 1. Trigger takeover on `/mnt/browser`, verify untrusted self-release fails closed, then
    //    release via real `HostCommandPlane::release_browser_takeover` over the Host Unix socket.
    rw_shell
        .write("/mnt/browser/ctl", b"open https://app.example.com/login")
        .await
        .unwrap();
    assert_eq!(
        rw_shell
            .write(
                "/mnt/browser/tabs/iso-tab-1/act",
                br#"{"action":"type","ref":"e1","text":"secret"}"#,
            )
            .await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        rw_shell
            .write("/mnt/browser/ctl", b"release iso-tab-1")
            .await,
        Err(ErrorCode::NoAccess)
    );
    let cp = HostCommandPlane::new(paths.clone());
    cp.release_browser_takeover("iso-tab-1")
        .await
        .expect("HostCommandPlane::release_browser_takeover must unlock tab");
    let png = rw_shell
        .cat("/mnt/browser/tabs/iso-tab-1/screenshot.png")
        .await
        .unwrap();
    assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));

    // 2. Re-trigger takeover and release via the real `alan workstation browser release-takeover` CLI.
    assert_eq!(
        rw_shell
            .write(
                "/mnt/browser/tabs/iso-tab-1/act",
                br#"{"action":"type","ref":"e1","text":"secret2"}"#,
            )
            .await,
        Err(ErrorCode::NoAccess)
    );
    let cli_release = tokio::process::Command::new(env!("CARGO_BIN_EXE_alan"))
        .args([
            "workstation",
            "browser",
            "release-takeover",
            "iso-tab-1",
            "--runtime-dir",
        ])
        .arg(&runtime_dir)
        .arg("--json")
        .output()
        .await
        .unwrap();
    assert!(
        cli_release.status.success(),
        "CLI release-takeover failed: {}",
        String::from_utf8_lossy(&cli_release.stderr)
    );
    assert!(
        rw_shell
            .cat("/mnt/browser/tabs/iso-tab-1/screenshot.png")
            .await
            .unwrap()
            .starts_with(&[0x89, b'P', b'N', b'G'])
    );

    // 3. Trigger high-impact yield, confirm via `HostCommandPlane`, then trigger a second yield
    //    and confirm via `alan workstation browser confirm-yield --approve`.
    rw_shell
        .write("/mnt/browser/ctl", b"open https://app.example.com/publish")
        .await
        .unwrap();
    assert_eq!(
        rw_shell
            .write("/mnt/browser/tabs/iso-tab-2/act", b"click e2")
            .await,
        Err(ErrorCode::NoAccess)
    );
    let r1: BrowserActionReceipt = serde_json::from_slice(
        &rw_shell
            .cat("/mnt/browser/tabs/iso-tab-2/act")
            .await
            .unwrap(),
    )
    .unwrap();
    let y1 = r1.high_impact_yield.unwrap().yield_id;
    cp.confirm_browser_high_impact_yield(&y1, true)
        .await
        .expect("HostCommandPlane::confirm_browser_high_impact_yield must approve yield");
    rw_shell
        .write("/mnt/browser/tabs/iso-tab-2/act", b"click e2")
        .await
        .expect("confirmed high-impact action must succeed");

    // Second high-impact click requires a fresh confirmation; approve via production CLI subcommand.
    assert_eq!(
        rw_shell
            .write("/mnt/browser/tabs/iso-tab-2/act", b"click e2")
            .await,
        Err(ErrorCode::NoAccess)
    );
    let r2: BrowserActionReceipt = serde_json::from_slice(
        &rw_shell
            .cat("/mnt/browser/tabs/iso-tab-2/act")
            .await
            .unwrap(),
    )
    .unwrap();
    let y2 = r2.high_impact_yield.unwrap().yield_id;
    let cli_confirm = tokio::process::Command::new(env!("CARGO_BIN_EXE_alan"))
        .args([
            "workstation",
            "browser",
            "confirm-yield",
            &y2,
            "--approve",
            "--runtime-dir",
        ])
        .arg(&runtime_dir)
        .arg("--json")
        .output()
        .await
        .unwrap();
    assert!(
        cli_confirm.status.success(),
        "CLI confirm-yield failed: {}",
        String::from_utf8_lossy(&cli_confirm.stderr)
    );
    rw_shell
        .write("/mnt/browser/tabs/iso-tab-2/act", b"click e2")
        .await
        .expect("CLI-confirmed high-impact action must succeed");

    let _ = shutdown_tx.send(());
    server.await.unwrap().unwrap();
    iso_handle.abort();
}
