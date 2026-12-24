use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use alan_ap::{ErrorCode, Fid, FileServer, InProcessTransport, OpenMode};
use alan_shell::Shell;
use async_trait::async_trait;
use base64::Engine;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use super::*;

#[derive(Clone)]
pub(super) struct StubTab {
    pub(super) id: String,
    pub(super) url: String,
    pub(super) title: String,
    pub(super) elements: Vec<BrowserElement>,
    pub(super) text: String,
    pub(super) png: Vec<u8>,
}

pub(super) struct StubCdpTransport {
    tabs: Mutex<BTreeMap<String, StubTab>>,
    next_id: Mutex<u64>,
    executed_commands: Mutex<Vec<(String, String, Value)>>,
    fail_snapshots: Mutex<bool>,
    inject_eval_exception: Mutex<bool>,
}

impl StubCdpTransport {
    pub(super) fn new() -> Self {
        Self {
            tabs: Mutex::new(BTreeMap::new()),
            next_id: Mutex::new(1),
            executed_commands: Mutex::new(Vec::new()),
            fail_snapshots: Mutex::new(false),
            inject_eval_exception: Mutex::new(false),
        }
    }

    pub(super) fn seed_tab(&self, tab: StubTab) {
        self.tabs.lock().unwrap().insert(tab.id.clone(), tab);
    }

    pub(super) fn set_tab_url(&self, tab_id: &str, url: &str) {
        if let Some(tab) = self.tabs.lock().unwrap().get_mut(tab_id) {
            tab.url = url.to_string();
        }
    }

    pub(super) fn set_tab_elements(&self, tab_id: &str, elements: Vec<BrowserElement>, text: &str) {
        if let Some(tab) = self.tabs.lock().unwrap().get_mut(tab_id) {
            tab.elements = elements;
            tab.text = text.to_string();
        }
    }

    pub(super) fn set_fail_snapshots(&self, fail: bool) {
        *self.fail_snapshots.lock().unwrap() = fail;
    }

    pub(super) fn set_inject_eval_exception(&self, inject: bool) {
        *self.inject_eval_exception.lock().unwrap() = inject;
    }

    pub(super) fn commands(&self) -> Vec<(String, String, Value)> {
        self.executed_commands.lock().unwrap().clone()
    }
}

#[async_trait]
impl CdpTransport for StubCdpTransport {
    async fn list_targets(&self) -> Result<Vec<CdpTargetInfo>, BrowserBackendError> {
        Ok(self
            .tabs
            .lock()
            .unwrap()
            .values()
            .map(|t| CdpTargetInfo {
                id: t.id.clone(),
                url: t.url.clone(),
                title: t.title.clone(),
                target_type: "page".to_string(),
                web_socket_debugger_url: Some(format!(
                    "ws://127.0.0.1:9222/devtools/page/{}",
                    t.id
                )),
            })
            .collect())
    }

    async fn create_target(&self, url: &str) -> Result<CdpTargetInfo, BrowserBackendError> {
        let mut next = self.next_id.lock().unwrap();
        let id = format!("tab-{}", *next);
        *next += 1;
        let tab = StubTab {
            id: id.clone(),
            url: url.to_string(),
            title: format!("Page {id}"),
            elements: vec![
                BrowserElement {
                    ref_id: "e1".to_string(),
                    role: "link".to_string(),
                    name: "Documentation".to_string(),
                    value: None,
                    href: Some("https://docs.example.com/guide".to_string()),
                    input_type: None,
                    autocomplete: None,
                    sensitive: None,
                    high_impact: None,
                    in_form: false,
                    disabled: false,
                },
                BrowserElement {
                    ref_id: "e2".to_string(),
                    role: "textbox".to_string(),
                    name: "Search".to_string(),
                    value: None,
                    href: None,
                    input_type: Some("text".to_string()),
                    autocomplete: None,
                    sensitive: None,
                    high_impact: None,
                    in_form: false,
                    disabled: false,
                },
                BrowserElement {
                    ref_id: "e3".to_string(),
                    role: "button".to_string(),
                    name: "Submit Form".to_string(),
                    value: None,
                    href: None,
                    input_type: Some("submit".to_string()),
                    autocomplete: None,
                    sensitive: None,
                    high_impact: None,
                    in_form: false,
                    disabled: false,
                },
            ],
            text: "Welcome to isolated browser page".to_string(),
            png: vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4],
        };
        self.tabs.lock().unwrap().insert(id.clone(), tab.clone());
        Ok(CdpTargetInfo {
            id: tab.id,
            url: tab.url,
            title: tab.title,
            target_type: "page".to_string(),
            web_socket_debugger_url: Some(format!("ws://127.0.0.1:9222/devtools/page/{id}")),
        })
    }

    async fn close_target(&self, target_id: &str) -> Result<(), BrowserBackendError> {
        self.tabs
            .lock()
            .unwrap()
            .remove(target_id)
            .map(|_| ())
            .ok_or_else(|| {
                BrowserBackendError::new(
                    ErrorCode::NotFound,
                    "BROWSER_TAB_NOT_FOUND",
                    format!("tab `{target_id}` not found"),
                )
            })
    }

    async fn send_command(
        &self,
        target_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, BrowserBackendError> {
        self.executed_commands.lock().unwrap().push((
            target_id.to_string(),
            method.to_string(),
            params.clone(),
        ));
        let mut tabs = self.tabs.lock().unwrap();
        let tab = tabs.get_mut(target_id).ok_or_else(|| {
            BrowserBackendError::new(
                ErrorCode::NotFound,
                "BROWSER_TAB_NOT_FOUND",
                format!("tab `{target_id}` not found"),
            )
        })?;
        match method {
            "Runtime.evaluate" => {
                let expr = params
                    .get("expression")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if expr.contains("data-alan-ref") && expr.contains("page_text_excerpt") {
                    if *self.fail_snapshots.lock().unwrap() {
                        return Err(BrowserBackendError::new(
                            ErrorCode::Io,
                            "BROWSER_CDP_DISCONNECTED",
                            "simulated CDP snapshot failure",
                        ));
                    }
                    Ok(json!({
                        "result": {
                            "value": {
                                "url": tab.url,
                                "title": tab.title,
                                "elements": tab.elements,
                                "page_text_excerpt": tab.text,
                            }
                        }
                    }))
                } else if *self.inject_eval_exception.lock().unwrap() {
                    Ok(json!({
                        "result": { "type": "object", "subtype": "error" },
                        "exceptionDetails": {
                            "text": "Uncaught TypeError: cannot click detached element",
                            "exception": { "description": "TypeError: element detached" }
                        }
                    }))
                } else {
                    Ok(json!({ "result": { "value": { "ok": true } } }))
                }
            }
            "Page.captureScreenshot" => Ok(json!({
                "data": base64::engine::general_purpose::STANDARD.encode(&tab.png)
            })),
            "Page.navigate" => {
                if let Some(url) = params.get("url").and_then(Value::as_str) {
                    if url.contains("nxdomain.invalid") {
                        return Ok(json!({
                            "frameId": "f1",
                            "errorText": "net::ERR_NAME_NOT_RESOLVED"
                        }));
                    }
                    tab.url = url.to_string();
                }
                Ok(json!({ "frameId": "f1" }))
            }
            _ => Ok(json!({})),
        }
    }
}

pub(super) fn isolated_fixture() -> (
    tempfile::TempDir,
    Arc<StubCdpTransport>,
    Arc<BrowserFs<CdpBrowserBackend<StubCdpTransport>>>,
    Shell,
) {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let downloads = dir.path().join("downloads");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::create_dir_all(&downloads).unwrap();
    let transport = Arc::new(StubCdpTransport::new());
    let backend =
        Arc::new(CdpBrowserBackend::isolated(transport.clone(), &profile, &downloads).unwrap());
    let server = Arc::new(BrowserFs::new(backend));
    let shell = Shell::new(InProcessTransport::new(server.clone()));
    (dir, transport, server, shell)
}

#[test]
fn isolated_profile_guard_rejects_primary_browser_and_library_paths() {
    let forbidden = [
        "/Users/alice/Library/Safari",
        "/Users/alice/Library/Cookies",
        "/Users/alice/Library/Application Support/Google/Chrome",
        "/Users/alice/Library/Application Support/Google/Chrome/Default",
        "/Users/alice/Library/Application Support/Arc",
        "/Users/alice/Library/Application Support/BraveSoftware/Brave-Browser",
        "/Users/alice/Library/Application Support/Firefox/Profiles",
        "/Users/alice/Library/Keychains",
        "/home/alice/.config/google-chrome",
        "/home/alice/.config/chromium",
        "/home/alice/.mozilla/firefox",
        "relative/profile",
        "/tmp/alan/../Users/alice/Library/Safari",
    ];
    for path in forbidden {
        let err = validate_isolated_profile_dir(Path::new(path))
            .expect_err(&format!("expected forbidden path `{path}` to be rejected"));
        assert!(
            matches!(err.code, ErrorCode::NoAccess | ErrorCode::BadRequest),
            "unexpected error for `{path}`: {err:?}"
        );
    }

    // Alan's own managed System Store path is explicitly permitted.
    assert!(
        validate_isolated_profile_dir(Path::new(
            "/Users/alice/Library/Application Support/Alan/System Store/browser/profile"
        ))
        .is_ok()
    );

    // Reject dangerous navigation URL schemes and embedded credentials.
    for bad_url in [
        "file:///etc/passwd",
        "chrome://settings",
        "javascript:alert(1)",
        "data:text/html,hi",
        "https://user:secret@example.com/login",
    ] {
        assert_eq!(validate_browser_url(bad_url), Err(ErrorCode::BadRequest));
    }
    assert!(validate_browser_url("https://example.com/docs").is_ok());
}

#[tokio::test]
async fn isolated_navigation_snapshot_act_commit_on_clunk_and_downloads() {
    let (dir, transport, server, shell) = isolated_fixture();

    // Commit-on-clunk: partial write to ctl must NOT open a tab before clunk.
    let fid = Fid::new(10);
    server.walk(Fid::ROOT, fid, &["ctl".into()]).await.unwrap();
    server.open(fid, OpenMode::Write).await.unwrap();
    server.write(fid, 0, b"open https://docs.").await.unwrap();
    assert!(shell.ls("/tabs").await.unwrap().is_empty());
    server.write(fid, 18, b"example.com/start").await.unwrap();
    assert!(shell.ls("/tabs").await.unwrap().is_empty());
    server.clunk(fid).await.unwrap();

    assert_eq!(shell.ls("/tabs").await.unwrap(), vec!["tab-1"]);
    let status: BrowserStatusSnapshot =
        serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
    assert_eq!(status.backend, BrowserBackendKind::Isolated);
    assert!(status.profile_isolated);
    assert_eq!(status.active_tab_count, 1);
    assert_eq!(status.last_opened_tab_id.as_deref(), Some("tab-1"));
    assert!(!status.primary_bridge.enabled);
    assert!(!status.primary_bridge.indicator.visible);
    // Zero raw Host OS path leaked into /mnt/browser/status.
    let status_text = String::from_utf8(shell.cat("/status").await.unwrap()).unwrap();
    assert!(!status_text.contains(&dir.path().display().to_string()));

    // Malformed ctl verb fails closed on clunk without mutating state.
    assert_eq!(
        shell.write("/ctl", b"destroy_all").await,
        Err(ErrorCode::BadRequest)
    );
    assert_eq!(shell.ls("/tabs").await.unwrap(), vec!["tab-1"]);

    // Snapshot returns structured DOM/AX refs and increments taint read counter.
    let snapshot = String::from_utf8(shell.cat("/tabs/tab-1/snapshot.txt").await.unwrap()).unwrap();
    assert!(snapshot.contains("[e1] link \"Documentation\""));
    assert!(snapshot.contains("[e2] textbox \"Search\""));
    assert!(snapshot.contains("[e3] button \"Submit Form\""));
    assert!(snapshot.contains("impact=form_submit"));

    // Ref-based act works via JSON and shorthand, never logging raw typed text in events.
    shell
        .write(
            "/tabs/tab-1/act",
            br#"{"action":"type","ref":"e2","text":"alan9 plan9"}"#,
        )
        .await
        .unwrap();
    shell.write("/tabs/tab-1/act", b"click e1").await.unwrap();
    let receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    assert!(receipt.ok);
    assert_eq!(receipt.action, BrowserActionKind::Click);
    assert!(!format!("{receipt:?}").contains("alan9 plan9"));

    // Screenshot serves PNG bytes.
    let png = shell.cat("/tabs/tab-1/screenshot.png").await.unwrap();
    assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));

    // Events stream records monotonic cursors with zero raw typed text.
    let events_raw = String::from_utf8(shell.cat("/tabs/tab-1/events").await.unwrap()).unwrap();
    let events: Vec<BrowserTabEvent> = events_raw
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(events.len() >= 3);
    assert!(events.windows(2).all(|w| w[0].cursor < w[1].cursor));
    assert!(!events_raw.contains("alan9 plan9"));

    // Downloads staging dir supports reads and rejects symlinks.
    let downloads_dir = dir.path().join("downloads");
    std::fs::write(downloads_dir.join("report.csv"), b"col1,col2\n1,2\n").unwrap();
    #[cfg(unix)]
    {
        let secret = dir.path().join("outside-secret.txt");
        std::fs::write(&secret, b"TOP_SECRET").unwrap();
        std::os::unix::fs::symlink(&secret, downloads_dir.join("leak.txt")).unwrap();
    }
    assert_eq!(shell.ls("/downloads").await.unwrap(), vec!["report.csv"]);
    assert_eq!(
        shell.cat("/downloads/report.csv").await.unwrap(),
        b"col1,col2\n1,2\n"
    );
    assert_eq!(
        shell.cat("/downloads/leak.txt").await,
        Err(ErrorCode::NotFound)
    );

    // Read-only clamp blocks mutations.
    let ro_server = Arc::new(BrowserFs::with_read_only(server.backend().clone(), true));
    let ro_shell = Shell::new(InProcessTransport::new(ro_server));
    assert_eq!(
        ro_shell.write("/ctl", b"open https://example.com").await,
        Err(ErrorCode::NoAccess)
    );
    assert!(!transport.commands().is_empty());
}

#[tokio::test]
async fn login_mfa_captcha_and_payment_trigger_takeover_yield_without_credential_leak() {
    let (_dir, transport, _server, shell) = isolated_fixture();
    shell
        .write("/ctl", b"open https://app.example.com/login")
        .await
        .unwrap();

    transport.set_tab_elements(
        "tab-1",
        vec![
            BrowserElement {
                ref_id: "e1".to_string(),
                role: "textbox".to_string(),
                name: "Password".to_string(),
                value: Some("pre-filled-secret-999".to_string()),
                href: None,
                input_type: Some("password".to_string()),
                autocomplete: Some("current-password".to_string()),
                sensitive: None,
                high_impact: None,
                in_form: false,
                disabled: false,
            },
            BrowserElement {
                ref_id: "e2".to_string(),
                role: "textbox".to_string(),
                name: "One-Time Code".to_string(),
                value: Some("482910".to_string()),
                href: None,
                input_type: Some("text".to_string()),
                autocomplete: Some("one-time-code".to_string()),
                sensitive: None,
                high_impact: None,
                in_form: false,
                disabled: false,
            },
            BrowserElement {
                ref_id: "e3".to_string(),
                role: "checkbox".to_string(),
                name: "I'm not a robot reCAPTCHA".to_string(),
                value: None,
                href: None,
                input_type: None,
                autocomplete: None,
                sensitive: None,
                high_impact: None,
                in_form: false,
                disabled: false,
            },
            BrowserElement {
                ref_id: "e4".to_string(),
                role: "button".to_string(),
                name: "Pay Now".to_string(),
                value: None,
                href: None,
                input_type: Some("submit".to_string()),
                autocomplete: None,
                sensitive: None,
                high_impact: None,
                in_form: false,
                disabled: false,
            },
        ],
        "Sign in with your password and complete verification",
    );

    // Snapshot masks sensitive values BEFORE returning text.
    let snap = String::from_utf8(shell.cat("/tabs/tab-1/snapshot.txt").await.unwrap()).unwrap();
    assert!(snap.contains("value=\"[REDACTED]\""));
    assert!(!snap.contains("pre-filled-secret-999"));
    assert!(!snap.contains("482910"));

    // Agent attempting to type a password fails closed and triggers live human takeover Yield.
    let cmd_count_before = transport.commands().len();
    let res = shell
        .write(
            "/tabs/tab-1/act",
            br#"{"action":"type","ref":"e1","text":"SuperSecretPass!2026"}"#,
        )
        .await;
    assert_eq!(res, Err(ErrorCode::NoAccess));

    // The secret was NEVER sent to CDP or written into any AgentFS file!
    let new_cmds = &transport.commands()[cmd_count_before..];
    assert!(
        !format!("{new_cmds:?}").contains("SuperSecretPass!2026"),
        "password leaked into CDP commands"
    );

    let status_raw = String::from_utf8(shell.cat("/status").await.unwrap()).unwrap();
    let meta_raw = String::from_utf8(shell.cat("/tabs/tab-1/meta.json").await.unwrap()).unwrap();
    let act_raw = String::from_utf8(shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    let events_raw = String::from_utf8(shell.cat("/tabs/tab-1/events").await.unwrap()).unwrap();
    for surface in [&status_raw, &meta_raw, &act_raw, &events_raw] {
        assert!(!surface.contains("SuperSecretPass!2026"));
        assert!(!surface.contains("pre-filled-secret-999"));
    }

    let status: BrowserStatusSnapshot = serde_json::from_str(&status_raw).unwrap();
    assert!(status.takeover.active);
    let yield_req = status.takeover.pending_yield.unwrap();
    assert_eq!(yield_req.kind, BROWSER_TAKEOVER_YIELD_KIND);
    assert_eq!(yield_req.reason, TakeoverReason::Login);
    assert_eq!(yield_req.credential_isolation, "direct_human_viewport_only");

    let receipt: BrowserActionReceipt = serde_json::from_str(&act_raw).unwrap();
    assert_eq!(
        receipt.error_code.as_deref(),
        Some("BROWSER_TAKEOVER_REQUIRED")
    );
    assert!(receipt.yield_request.is_some());

    // During active takeover, DOM scraping pauses, screenshots are refused, and actions fail closed.
    let paused_snap =
        String::from_utf8(shell.cat("/tabs/tab-1/snapshot.txt").await.unwrap()).unwrap();
    assert!(paused_snap.contains("takeover_active: true"));
    assert_eq!(
        shell.cat("/tabs/tab-1/screenshot.png").await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        shell.write("/tabs/tab-1/act", b"click e4").await,
        Err(ErrorCode::NoAccess)
    );

    // Human releases takeover via ctl; payment/CAPTCHA still trigger fresh takeover if attempted!
    shell.write("/ctl", b"release tab-1").await.unwrap();
    let after_release: BrowserStatusSnapshot =
        serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
    assert!(!after_release.takeover.active);
    assert!(shell.cat("/tabs/tab-1/screenshot.png").await.is_ok());

    // Clicking CAPTCHA (e3) or Pay Now (e4) triggers respective takeover reasons cleanly.
    assert_eq!(
        shell.write("/tabs/tab-1/act", b"click e3").await,
        Err(ErrorCode::NoAccess)
    );
    let cap_status: BrowserStatusSnapshot =
        serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
    assert_eq!(
        cap_status.takeover.pending_yield.unwrap().reason,
        TakeoverReason::Captcha
    );
    shell.write("/ctl", b"release tab-1").await.unwrap();

    assert_eq!(
        shell.write("/tabs/tab-1/act", b"click e4").await,
        Err(ErrorCode::NoAccess)
    );
    let pay_status: BrowserStatusSnapshot =
        serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
    assert_eq!(
        pay_status.takeover.pending_yield.unwrap().reason,
        TakeoverReason::Payment
    );
}

#[tokio::test]
async fn primary_browser_bridge_is_disabled_by_default_and_strictly_scoped_when_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let downloads = dir.path().join("downloads");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::create_dir_all(&downloads).unwrap();

    let iso_transport = Arc::new(StubCdpTransport::new());
    let primary_transport = Arc::new(StubCdpTransport::new());
    primary_transport.seed_tab(StubTab {
        id: "primary-docs".to_string(),
        url: "https://docs.example.com/api".to_string(),
        title: "Docs".to_string(),
        elements: vec![BrowserElement {
            ref_id: "e1".to_string(),
            role: "button".to_string(),
            name: "Edit".to_string(),
            value: None,
            href: None,
            input_type: None,
            autocomplete: None,
            sensitive: None,
            high_impact: None,
            in_form: false,
            disabled: false,
        }],
        text: "Approved primary docs tab".to_string(),
        png: vec![0x89, b'P', b'N', b'G', 1, 2],
    });
    primary_transport.seed_tab(StubTab {
        id: "primary-bank".to_string(),
        url: "https://bank.private.org/accounts".to_string(),
        title: "Bank".to_string(),
        elements: vec![],
        text: "Private banking tab".to_string(),
        png: vec![0x89, b'P', b'N', b'G', 3, 4],
    });
    primary_transport.seed_tab(StubTab {
        id: "primary-spoof".to_string(),
        url: "https://evil-docs.example.com/phish".to_string(),
        title: "Spoof".to_string(),
        elements: vec![],
        text: "Spoofed suffix".to_string(),
        png: vec![0x89, b'P', b'N', b'G', 5, 6],
    });

    let isolated =
        Arc::new(CdpBrowserBackend::isolated(iso_transport, &profile, &downloads).unwrap());
    let relay = Arc::new(CdpBrowserBackend::primary_bridge_relay(
        primary_transport.clone(),
    ));
    // Starts with default disabled policy.
    let server = Arc::new(BrowserFs::with_primary_bridge(
        isolated,
        Some((relay, PrimaryBridgePolicy::default())),
        false,
    ));
    let shell = Shell::new(InProcessTransport::new(server.clone()));

    // Default: isolated only, primary bridge disabled and inaccessible.
    let default_status: BrowserStatusSnapshot =
        serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
    assert_eq!(default_status.backend, BrowserBackendKind::Isolated);
    assert!(!default_status.primary_bridge.enabled);
    assert!(!default_status.primary_bridge.indicator.visible);
    assert_eq!(
        shell.write("/ctl", b"switch_backend primary_bridge").await,
        Err(ErrorCode::NoAccess)
    );
    assert!(shell.ls("/tabs").await.unwrap().is_empty());

    // Operator explicitly enables primary bridge for `docs.example.com` only (read-only mutations).
    let policy =
        PrimaryBridgePolicy::enabled_for(vec!["docs.example.com".into()], vec![], false).unwrap();
    server.update_primary_bridge_policy(policy);
    shell
        .write("/ctl", b"switch_backend primary_bridge")
        .await
        .unwrap();

    let bridged_status: BrowserStatusSnapshot =
        serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
    assert_eq!(bridged_status.backend, BrowserBackendKind::PrimaryBridge);
    assert!(bridged_status.primary_bridge.active);
    assert!(bridged_status.primary_bridge.ephemeral_lease);
    assert!(bridged_status.primary_bridge.indicator.visible);
    assert!(
        bridged_status
            .primary_bridge
            .indicator
            .banner_text
            .as_deref()
            .is_some_and(|b| b.contains("docs.example.com"))
    );

    // Only `primary-docs` is visible; bank and suffix-spoofed domain are hidden and inaccessible.
    assert_eq!(shell.ls("/tabs").await.unwrap(), vec!["primary-docs"]);
    assert_eq!(
        shell.cat("/tabs/primary-bank/snapshot.txt").await,
        Err(ErrorCode::NotFound)
    );
    assert_eq!(
        shell.cat("/tabs/primary-spoof/snapshot.txt").await,
        Err(ErrorCode::NotFound)
    );
    assert_eq!(
        shell
            .write("/ctl", b"open https://bank.private.org/transfer")
            .await,
        Err(ErrorCode::NoAccess)
    );

    // Snapshot and meta include visible bridge indicator.
    let snap =
        String::from_utf8(shell.cat("/tabs/primary-docs/snapshot.txt").await.unwrap()).unwrap();
    assert!(snap.contains("bridge_indicator:"));
    let meta: BrowserTabMeta =
        serde_json::from_slice(&shell.cat("/tabs/primary-docs/meta.json").await.unwrap()).unwrap();
    assert!(meta.bridged);
    assert!(meta.bridge_indicator.unwrap().visible);

    // Bridged-tab mutation fails closed without explicit mutation authorization.
    assert_eq!(
        shell.write("/tabs/primary-docs/act", b"click e1").await,
        Err(ErrorCode::NoAccess)
    );
    let act_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/primary-docs/act").await.unwrap()).unwrap();
    assert_eq!(
        act_receipt.error_code.as_deref(),
        Some("PRIMARY_BRIDGE_MUTATION_BLOCKED")
    );

    // If the approved tab redirects off-domain, access fails closed immediately.
    primary_transport.set_tab_url("primary-docs", "https://bank.private.org/redirected");
    assert!(shell.ls("/tabs").await.unwrap().is_empty());
    assert_eq!(
        shell.cat("/tabs/primary-docs/snapshot.txt").await,
        Err(ErrorCode::NotFound)
    );

    // Switching back to isolated hides the bridge indicator.
    shell
        .write("/ctl", b"switch_backend isolated")
        .await
        .unwrap();
    let back: BrowserStatusSnapshot =
        serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
    assert_eq!(back.backend, BrowserBackendKind::Isolated);
    assert!(!back.primary_bridge.active);
    assert!(!back.primary_bridge.indicator.visible);

    // Combined domain + tab policy uses strict intersection (AND) and rejects internal schemes.
    let intersection = PrimaryBridgePolicy::enabled_for(
        vec!["docs.example.com".into()],
        vec!["primary-docs".into()],
        false,
    )
    .unwrap();
    assert!(intersection.is_tab_allowed("primary-docs", "https://docs.example.com/a"));
    assert!(!intersection.is_tab_allowed("other-tab", "https://docs.example.com/a"));
    assert!(!intersection.is_tab_allowed("primary-docs", "https://bank.private.org/"));
    assert!(!intersection.is_tab_allowed("primary-docs", "chrome://settings"));
    let tab_only =
        PrimaryBridgePolicy::enabled_for(vec![], vec!["primary-docs".into()], false).unwrap();
    assert!(!tab_only.is_tab_allowed("primary-docs", "chrome://settings"));
    assert!(!tab_only.is_tab_allowed("primary-docs", "file:///etc/passwd"));
}

#[tokio::test]
async fn dynamic_login_modal_without_rereading_snapshot_triggers_takeover_and_symlink_profile_blocked()
 {
    #[cfg(unix)]
    {
        let dir = tempfile::tempdir().unwrap();
        let bad_link = dir.path().join("sneaky-profile");
        std::os::unix::fs::symlink("/Users/alice/Library/Safari", &bad_link).unwrap();
        assert_eq!(
            validate_isolated_profile_dir(&bad_link).unwrap_err().code,
            ErrorCode::NoAccess
        );
    }

    let (_dir, transport, _server, shell) = isolated_fixture();
    shell
        .write("/ctl", b"open https://docs.example.com/start")
        .await
        .unwrap();
    // Read initial benign snapshot so cache has `e2 = Search` (non-sensitive).
    let initial = String::from_utf8(shell.cat("/tabs/tab-1/snapshot.txt").await.unwrap()).unwrap();
    assert!(initial.contains("[e2] textbox \"Search\""));

    // Page dynamically swaps to a login modal WITHOUT the agent re-reading snapshot.txt.
    transport.set_tab_url("tab-1", "https://docs.example.com/login");
    transport.set_tab_elements(
        "tab-1",
        vec![BrowserElement {
            ref_id: "e2".to_string(),
            role: "textbox".to_string(),
            name: "Password".to_string(),
            value: None,
            href: None,
            input_type: Some("password".to_string()),
            autocomplete: Some("current-password".to_string()),
            sensitive: None,
            high_impact: None,
            in_form: false,
            disabled: false,
        }],
        "Session expired — sign in",
    );

    // Mutating act MUST re-inspect live DOM and fail closed into human takeover without leaking text!
    assert_eq!(
        shell
            .write(
                "/tabs/tab-1/act",
                br#"{"action":"type","ref":"e2","text":"DynamicModalSecret!99"}"#,
            )
            .await,
        Err(ErrorCode::NoAccess)
    );
    let act_raw = String::from_utf8(shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    assert!(!act_raw.contains("DynamicModalSecret!99"));
    assert!(act_raw.contains("BROWSER_TAKEOVER_REQUIRED"));
}

#[tokio::test]
async fn real_ws_cdp_transport_round_trips_over_loopback_http_and_websocket() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        for _ in 0..4 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut peek = [0u8; 2048];
            let n = stream.peek(&mut peek).await.unwrap();
            let req = String::from_utf8_lossy(&peek[..n]).to_string();
            if req.contains("Upgrade: websocket") || req.contains("upgrade: websocket") {
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                if let Some(Ok(Message::Text(text))) = ws.next().await {
                    let msg: Value = serde_json::from_str(&text).unwrap();
                    let id = msg["id"].as_u64().unwrap();
                    let method = msg["method"].as_str().unwrap();
                    let result = match method {
                        "Runtime.evaluate" => json!({
                            "result": {
                                "value": {
                                    "url": "https://example.com/",
                                    "title": "Loopback CDP",
                                    "elements": [{
                                        "ref_id": "e1",
                                        "role": "link",
                                        "name": "More info",
                                        "href": "https://example.com/more"
                                    }],
                                    "page_text_excerpt": "Hello over real WebSocket CDP"
                                }
                            }
                        }),
                        "Page.captureScreenshot" => json!({
                            "data": base64::engine::general_purpose::STANDARD
                                .encode([0x89u8, b'P', b'N', b'G', 9, 9])
                        }),
                        _ => json!({}),
                    };
                    let reply = json!({ "id": id, "result": result }).to_string();
                    ws.send(Message::Text(reply.into())).await.unwrap();
                }
            } else {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf).await.unwrap();
                let target = json!({
                    "id": "ws-tab-1",
                    "type": "page",
                    "title": "Loopback CDP",
                    "url": "https://example.com/",
                    "webSocketDebuggerUrl": format!("ws://{addr}/devtools/page/ws-tab-1")
                });
                let body = if req.starts_with("PUT /json/new") {
                    target.to_string()
                } else {
                    json!([target]).to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(resp.as_bytes()).await.unwrap();
            }
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let downloads = dir.path().join("downloads");
    let transport = Arc::new(
        WsCdpTransport::isolated(IsolatedChromiumConfig {
            profile_dir: profile.clone(),
            downloads_dir: downloads.clone(),
            chromium_bin: None,
            cdp_endpoint_url: Some(format!("http://{addr}")),
            headless: true,
        })
        .unwrap(),
    );
    let backend = Arc::new(CdpBrowserBackend::isolated(transport, &profile, &downloads).unwrap());
    let fs = Arc::new(BrowserFs::new(backend));
    let shell = Shell::new(InProcessTransport::new(fs));

    let snap = String::from_utf8(shell.cat("/tabs/ws-tab-1/snapshot.txt").await.unwrap()).unwrap();
    assert!(snap.contains("Hello over real WebSocket CDP"));
    assert!(snap.contains("[e1] link \"More info\""));

    let _ = server_task.await;
}

#[tokio::test]
async fn concurrent_open_commands_strictly_respect_max_open_tabs_limit() {
    let (_dir, transport, server, shell) = isolated_fixture();
    for i in 1..MAX_OPEN_TABS {
        transport.seed_tab(StubTab {
            id: format!("seed-{i}"),
            url: format!("https://docs.example.com/{i}"),
            title: format!("Tab {i}"),
            elements: vec![],
            text: String::new(),
            png: vec![],
        });
    }

    // With 31 tabs already open, launch 6 concurrent `open` commands: strictly 1 may succeed
    // and the remaining 5 MUST fail closed with `BadRequest` (never exceeding `MAX_OPEN_TABS`).
    let mut handles = Vec::new();
    for idx in 0..6 {
        let s = Shell::new(InProcessTransport::new(server.clone()));
        handles.push(tokio::spawn(async move {
            s.write(
                "/ctl",
                format!("open https://docs.example.com/race-{idx}").as_bytes(),
            )
            .await
        }));
    }
    let mut ok_count = 0;
    let mut err_count = 0;
    for h in handles {
        match h.await.unwrap() {
            Ok(()) => ok_count += 1,
            Err(ErrorCode::BadRequest) => err_count += 1,
            Err(other) => panic!("unexpected error code: {other:?}"),
        }
    }
    assert_eq!(ok_count, 1, "strictly one concurrent open should succeed");
    assert_eq!(err_count, 5, "remaining concurrent opens must fail closed");
    assert_eq!(shell.ls("/tabs").await.unwrap().len(), MAX_OPEN_TABS);
}

#[tokio::test]
async fn stale_tab_reconciliation_preserves_live_takeover_and_backend_enforces_lock() {
    let (_dir, _transport, server, shell) = isolated_fixture();
    shell
        .write("/ctl", b"open https://docs.example.com/start")
        .await
        .unwrap();
    shell.write("/ctl", b"takeover tab-1 login").await.unwrap();

    // Simulate a stale CDP tab list (captured before tab-1 existed) reconciling after takeover:
    // epoch mismatch (`allow_eviction = false`) MUST NOT erase tab-1, AND even if a tab record is
    // later re-inserted, `active_takeovers` restores the takeover lock!
    {
        let mut state = server.state.lock().await;
        state.sync_backend_tabs(Vec::new(), BrowserBackendKind::Isolated, false);
        assert!(
            state
                .tabs
                .get(&(BrowserBackendKind::Isolated, "tab-1".to_string()))
                .is_some_and(|t| t.takeover.is_some()),
            "stale non-evicting reconciliation must preserve tab-1 takeover"
        );
        // Even after forced eviction + re-appearance, `active_takeovers` restores the lock.
        state.sync_backend_tabs(Vec::new(), BrowserBackendKind::Isolated, true);
        state.sync_backend_tabs(
            vec![BackendTabSummary {
                id: "tab-1".to_string(),
                url: "https://docs.example.com/start".to_string(),
                title: "Page tab-1".to_string(),
                backend: BrowserBackendKind::Isolated,
                loading: false,
                target_id: Some("tab-1".to_string()),
            }],
            BrowserBackendKind::Isolated,
            true,
        );
        assert!(
            state
                .tabs
                .get(&(BrowserBackendKind::Isolated, "tab-1".to_string()))
                .is_some_and(|t| t.takeover.is_some()),
            "unreleased takeover must survive tab re-sync until explicit release"
        );
    }

    // Defense in depth: CdpBrowserBackend itself refuses snapshot, screenshot, and actions
    // directly while `active_takeovers` holds `tab-1`.
    let backend = server.backend();
    assert_eq!(
        backend.snapshot_tab("tab-1").await.unwrap_err().code,
        ErrorCode::NoAccess
    );
    assert_eq!(
        backend.screenshot_tab("tab-1").await.unwrap_err().code,
        ErrorCode::NoAccess
    );
    let click = BrowserActionRequest::parse(b"click e1").unwrap();
    assert_eq!(
        backend
            .perform_action("tab-1", &click)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NoAccess
    );

    // Explicit release unlocks both BrowserFs and CdpBrowserBackend cleanly.
    shell.write("/ctl", b"release tab-1").await.unwrap();
    assert!(backend.screenshot_tab("tab-1").await.is_ok());
}
