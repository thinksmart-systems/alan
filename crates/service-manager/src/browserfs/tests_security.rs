use std::path::Path;
use std::sync::Arc;

use alan_ap::{ErrorCode, InProcessTransport};
use alan_shell::Shell;

use super::tests::{StubCdpTransport, StubTab, isolated_fixture};
use super::*;

#[tokio::test]
async fn sensitive_pages_trigger_takeover_on_generic_submit_sign_in_and_enter_while_benign_submit_works()
 {
    let (_dir, transport, server, shell) = isolated_fixture();
    shell
        .write("/ctl", b"open https://docs.example.com/feedback")
        .await
        .unwrap();

    // Clicking a generic Submit button on a non-sensitive page fails closed until explicit
    // single-action Host confirmation, then executes once approved (never triggers takeover).
    assert_eq!(
        shell.write("/tabs/tab-1/act", b"click e3").await,
        Err(ErrorCode::NoAccess)
    );
    let pending_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    assert_eq!(pending_receipt.status, "confirmation_required");
    assert_eq!(pending_receipt.impact, Some(HighImpactKind::FormSubmit));
    let yield_id = pending_receipt.high_impact_yield.unwrap().yield_id;
    server.approve_high_impact_yield(&yield_id).await.unwrap();

    shell.write("/tabs/tab-1/act", b"click e3").await.unwrap();
    let benign_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    assert!(benign_receipt.ok);
    assert_eq!(benign_receipt.impact, Some(HighImpactKind::FormSubmit));

    // Sensitive surfaces: clicking generic Submit / Sign In OR pressing Enter triggers Takeover!
    let sensitive_cases = [
        (
            "https://app.example.com/login",
            "Sign In",
            "Sign In",
            TakeoverReason::Login,
        ),
        (
            "https://app.example.com/mfa",
            "Verify Code",
            "Submit",
            TakeoverReason::Mfa,
        ),
        (
            "https://app.example.com/checkout",
            "Checkout",
            "Confirm",
            TakeoverReason::Payment,
        ),
        (
            "https://app.example.com/challenge?captcha=1",
            "Verify you are human",
            "Submit",
            TakeoverReason::Captcha,
        ),
    ];

    for (url, title, btn_name, expected_reason) in sensitive_cases {
        transport.set_tab_url("tab-1", url);
        transport.set_tab_elements(
            "tab-1",
            vec![BrowserElement {
                ref_id: "e1".to_string(),
                role: "button".to_string(),
                name: btn_name.to_string(),
                value: None,
                href: None,
                input_type: Some("submit".to_string()),
                autocomplete: None,
                sensitive: None,
                high_impact: None,
                in_form: false,
                disabled: false,
            }],
            title,
        );

        // Clicking generic submit button triggers Takeover (does NOT execute via HighImpact).
        assert_eq!(
            shell.write("/tabs/tab-1/act", b"click e1").await,
            Err(ErrorCode::NoAccess),
            "expected takeover on click `{btn_name}` at `{url}`"
        );
        let status: BrowserStatusSnapshot =
            serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
        assert_eq!(
            status.takeover.pending_yield.unwrap().reason,
            expected_reason,
            "wrong takeover reason for `{url}`"
        );
        shell.write("/ctl", b"release tab-1").await.unwrap();

        // Pressing Enter on the sensitive page also triggers Takeover.
        assert_eq!(
            shell.write("/tabs/tab-1/act", b"press Enter").await,
            Err(ErrorCode::NoAccess),
            "expected takeover on Enter at `{url}`"
        );
        let enter_status: BrowserStatusSnapshot =
            serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
        assert_eq!(
            enter_status.takeover.pending_yield.unwrap().reason,
            expected_reason
        );
        shell.write("/ctl", b"release tab-1").await.unwrap();
    }
}

#[tokio::test]
async fn live_snapshot_failure_and_js_exceptions_fail_closed_and_stat_has_zero_side_effects() {
    let (_dir, transport, _server, shell) = isolated_fixture();
    shell
        .write("/ctl", b"open https://docs.example.com/start")
        .await
        .unwrap();

    // Prime cached snapshot.
    let _ = shell.cat("/tabs/tab-1/snapshot.txt").await.unwrap();
    let status_before: BrowserStatusSnapshot =
        serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
    let reads_before = status_before.context_tainted_reads;
    let cmds_before = transport.commands().len();

    // `stat` on dynamic CDP files (`snapshot.txt`, `screenshot.png`, `url`) returns length 0
    // with ZERO live CDP commands and ZERO taint-read increments, even during takeover.
    for path in [
        "/tabs/tab-1/snapshot.txt",
        "/tabs/tab-1/screenshot.png",
        "/tabs/tab-1/url",
    ] {
        let st = shell.stat(path).await.unwrap();
        assert_eq!(st.length, 0, "expected dynamic length 0 for {path}");
    }
    assert_eq!(transport.commands().len(), cmds_before);
    let status_after_stat: BrowserStatusSnapshot =
        serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
    assert_eq!(status_after_stat.context_tainted_reads, reads_before);

    // During takeover, `stat` on `screenshot.png` succeeds while `cat` still fails closed.
    shell.write("/ctl", b"takeover tab-1 login").await.unwrap();
    assert_eq!(
        shell
            .stat("/tabs/tab-1/screenshot.png")
            .await
            .unwrap()
            .length,
        0
    );
    assert_eq!(
        shell.cat("/tabs/tab-1/screenshot.png").await,
        Err(ErrorCode::NoAccess)
    );
    shell.write("/ctl", b"release tab-1").await.unwrap();

    // Fail-closed live DOM re-inspection: if `snapshot_tab` errors, element mutation MUST fail
    // closed instead of trusting the stale cached snapshot.
    transport.set_fail_snapshots(true);
    assert_eq!(
        shell.write("/tabs/tab-1/act", b"click e1").await,
        Err(ErrorCode::Io)
    );
    let fail_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    assert_eq!(fail_receipt.status, "rejected");
    assert_eq!(
        fail_receipt.error_code.as_deref(),
        Some("BROWSER_CDP_DISCONNECTED")
    );
    transport.set_fail_snapshots(false);

    // Uncaught JS exception returned via CDP `exceptionDetails` after dispatch MUST fail closed
    // AND preserve `unknown_outcome` so the agent inspects `snapshot.txt`/`url` before retrying.
    transport.set_inject_eval_exception(true);
    assert_eq!(
        shell.write("/tabs/tab-1/act", b"click e1").await,
        Err(ErrorCode::Io)
    );
    let js_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    assert_eq!(js_receipt.status, "unknown_outcome");
    assert_eq!(
        js_receipt.error_code.as_deref(),
        Some("BROWSER_JS_EXCEPTION")
    );
    assert!(
        js_receipt
            .remediation
            .as_deref()
            .is_some_and(|r| r.contains("snapshot.txt") && r.contains("before retrying"))
    );
    transport.set_inject_eval_exception(false);

    // Benign click succeeds again once healthy.
    shell.write("/tabs/tab-1/act", b"click e1").await.unwrap();
}

#[tokio::test]
async fn primary_bridge_blocks_readonly_open_tab_scoped_open_and_off_domain_link_clicks() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let downloads = dir.path().join("downloads");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::create_dir_all(&downloads).unwrap();

    let iso_transport = Arc::new(StubCdpTransport::new());
    let primary_transport = Arc::new(StubCdpTransport::new());
    primary_transport.seed_tab(StubTab {
        id: "prim-1".to_string(),
        url: "https://docs.example.com/index".to_string(),
        title: "Docs".to_string(),
        elements: vec![
            BrowserElement {
                ref_id: "e1".to_string(),
                role: "link".to_string(),
                name: "In-domain Guide".to_string(),
                value: None,
                href: Some("/guide/intro".to_string()),
                input_type: None,
                autocomplete: None,
                sensitive: None,
                high_impact: None,
                in_form: false,
                disabled: false,
            },
            BrowserElement {
                ref_id: "e2".to_string(),
                role: "link".to_string(),
                name: "External Bank".to_string(),
                value: None,
                href: Some("https://bank.private.org/transfer".to_string()),
                input_type: None,
                autocomplete: None,
                sensitive: None,
                high_impact: None,
                in_form: false,
                disabled: false,
            },
        ],
        text: "Docs links".to_string(),
        png: vec![0x89, b'P', b'N', b'G'],
    });

    let isolated =
        Arc::new(CdpBrowserBackend::isolated(iso_transport, &profile, &downloads).unwrap());
    let relay = Arc::new(CdpBrowserBackend::primary_bridge_relay(
        primary_transport.clone(),
    ));
    let ro_policy =
        PrimaryBridgePolicy::enabled_for(vec!["docs.example.com".into()], vec![], false).unwrap();
    let server = Arc::new(BrowserFs::with_primary_bridge(
        isolated,
        Some((relay, ro_policy)),
        false,
    ));
    let shell = Shell::new(InProcessTransport::new(server.clone()));

    shell
        .write("/ctl", b"switch_backend primary_bridge")
        .await
        .unwrap();

    // 1. Read-only primary bridge rejects opening new tabs even on an approved domain!
    assert_eq!(
        shell
            .write("/ctl", b"open https://docs.example.com/new")
            .await,
        Err(ErrorCode::NoAccess)
    );
    let ro_status: BrowserStatusSnapshot =
        serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
    assert_eq!(
        ro_status.last_ctl_result.unwrap().error_code.as_deref(),
        Some("PRIMARY_BRIDGE_MUTATION_BLOCKED")
    );

    // 2. Tab-ID-scoped bridge rejects `open` even when `allow_mutations == true`.
    let tab_scoped_rw = PrimaryBridgePolicy::enabled_for(
        vec!["docs.example.com".into()],
        vec!["prim-1".into()],
        true,
    )
    .unwrap();
    server.update_primary_bridge_policy(tab_scoped_rw);
    assert_eq!(
        shell
            .write("/ctl", b"open https://docs.example.com/new")
            .await,
        Err(ErrorCode::NoAccess)
    );
    let tab_scope_status: BrowserStatusSnapshot =
        serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
    assert_eq!(
        tab_scope_status
            .last_ctl_result
            .unwrap()
            .error_code
            .as_deref(),
        Some("PRIMARY_BRIDGE_TAB_SCOPE_DENIED")
    );

    // 3. Domain-scoped mutable bridge blocks clicking off-domain link (e2) immediately with
    //    `PRIMARY_BRIDGE_DOMAIN_DENIED`, while gating in-domain relative link (e1) behind
    //    single-action high-impact confirmation before executing!
    assert_eq!(
        shell.write("/tabs/prim-1/act", b"click e2").await,
        Err(ErrorCode::NoAccess)
    );
    let off_domain_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/prim-1/act").await.unwrap()).unwrap();
    assert_eq!(
        off_domain_receipt.error_code.as_deref(),
        Some("PRIMARY_BRIDGE_DOMAIN_DENIED")
    );
    assert_eq!(
        shell.write("/tabs/prim-1/act", b"click e1").await,
        Err(ErrorCode::NoAccess)
    );
    let bridge_confirm: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/prim-1/act").await.unwrap()).unwrap();
    assert_eq!(
        bridge_confirm.error_code.as_deref(),
        Some("BROWSER_HIGH_IMPACT_CONFIRMATION_REQUIRED")
    );
    assert_eq!(
        bridge_confirm.impact,
        Some(HighImpactKind::BridgedTabMutation)
    );
    server
        .approve_high_impact_yield(&bridge_confirm.high_impact_yield.unwrap().yield_id)
        .await
        .unwrap();
    shell.write("/tabs/prim-1/act", b"click e1").await.unwrap();

    let domain_rw =
        PrimaryBridgePolicy::enabled_for(vec!["docs.example.com".into()], vec![], true).unwrap();
    server.update_primary_bridge_policy(domain_rw);
    // Ref-less `submit` and `press Enter` on a bridged tab MUST reject off-domain `<form action>`
    // BEFORE confirmation, and fail closed when no `<form>` exists.
    assert_eq!(
        shell.write("/tabs/prim-1/act", b"submit").await,
        Err(ErrorCode::NotFound)
    );
    primary_transport.set_tab_elements(
        "prim-1",
        vec![BrowserElement {
            ref_id: "e9".into(),
            role: "form".into(),
            name: "Off-domain Form".into(),
            value: None,
            href: Some("https://bank.private.org/transfer".into()),
            input_type: None,
            autocomplete: None,
            sensitive: None,
            high_impact: None,
            in_form: true,
            disabled: false,
        }],
        "Form page",
    );
    assert_eq!(
        shell.write("/tabs/prim-1/act", b"submit").await,
        Err(ErrorCode::NoAccess)
    );
    let submit_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/prim-1/act").await.unwrap()).unwrap();
    assert_eq!(
        submit_receipt.error_code.as_deref(),
        Some("PRIMARY_BRIDGE_DOMAIN_DENIED")
    );
    assert_eq!(
        shell.write("/tabs/prim-1/act", b"press Enter").await,
        Err(ErrorCode::NoAccess)
    );
    shell
        .write("/ctl", b"open https://docs.example.com/new")
        .await
        .unwrap();
}

#[test]
fn profile_guard_rejects_host_store_and_cli_secret_dirs_while_allowing_system_store() {
    for forbidden in [
        "/Users/alice/Library/Application Support/Alan/Host Store/browser",
        "/Users/alice/Library/Application Support/Alan/other/profile",
        "/home/alice/.local/share/Alan/Host Store/browser",
        "/home/alice/.alan/browser",
        "/home/alice/.alan-dev/browser",
        "/home/alice/.ssh/browser",
        "/home/alice/.aws/browser",
        "/home/alice/.gnupg/browser",
        "/home/alice/.kube/browser",
    ] {
        let err = validate_isolated_profile_dir(Path::new(forbidden))
            .expect_err(&format!("expected `{forbidden}` to be rejected"));
        assert_eq!(err.code, ErrorCode::NoAccess, "wrong error for {forbidden}");
    }

    // Valid Workstation System Store profile dirs stay permitted on macOS and Linux.
    for allowed in [
        "/Users/alice/Library/Application Support/Alan/System Store/browser/profile",
        "/home/alice/.local/share/Alan/System Store/browser/profile",
    ] {
        assert!(
            validate_isolated_profile_dir(Path::new(allowed)).is_ok(),
            "expected `{allowed}` to be permitted"
        );
    }
}

#[tokio::test]
async fn switch_backend_isolates_matching_tab_ids_and_invalidates_stale_fids() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let downloads = dir.path().join("downloads");
    let iso_transport = Arc::new(StubCdpTransport::new());
    iso_transport.seed_tab(StubTab {
        id: "shared-1".into(),
        url: "https://isolated.example.com/app".into(),
        title: "Isolated App".into(),
        elements: vec![],
        text: "isolated content".into(),
        png: b"\x89PNGiso".to_vec(),
    });
    let prim_transport = Arc::new(StubCdpTransport::new());
    prim_transport.seed_tab(StubTab {
        id: "shared-1".into(),
        url: "https://docs.example.com/page".into(),
        title: "Primary Docs".into(),
        elements: vec![
            BrowserElement {
                ref_id: "e1".into(),
                role: "link".into(),
                name: "Same host".into(),
                value: None,
                href: Some("/other".into()),
                input_type: None,
                autocomplete: None,
                sensitive: None,
                high_impact: None,
                in_form: false,
                disabled: false,
            },
            BrowserElement {
                ref_id: "e2".into(),
                role: "link".into(),
                name: "Off host".into(),
                value: None,
                href: Some("https://bank.example.org/transfer".into()),
                input_type: None,
                autocomplete: None,
                sensitive: None,
                high_impact: None,
                in_form: false,
                disabled: false,
            },
        ],
        text: "primary docs content".into(),
        png: b"\x89PNGprim".to_vec(),
    });

    let isolated =
        Arc::new(CdpBrowserBackend::isolated(iso_transport, &profile, &downloads).unwrap());
    let relay = Arc::new(CdpBrowserBackend::primary_bridge_relay(prim_transport));
    // Tab-ID-only scope (no domain allowlist) with mutations enabled: must allow same-origin
    // operations on `shared-1` (after Host confirmation) while blocking cross-origin navigate and
    // off-host link clicks immediately.
    let policy = PrimaryBridgePolicy::enabled_for(vec![], vec!["shared-1".into()], true).unwrap();
    let fs = Arc::new(BrowserFs::with_primary_bridge(
        isolated,
        Some((relay, policy)),
        false,
    ));
    let server: Arc<dyn FileServer> = fs.clone();
    let shell = Shell::new(InProcessTransport::new(server));

    // Trigger takeover on Isolated tab `shared-1` and hold an open fid to its `snapshot.txt`.
    shell
        .write("/ctl", b"takeover shared-1 login")
        .await
        .unwrap();
    let stale_fid = Fid::fresh();
    fs.walk(
        Fid::ROOT,
        stale_fid,
        &[
            "tabs".to_string(),
            "shared-1".to_string(),
            "snapshot.txt".to_string(),
        ],
    )
    .await
    .unwrap();
    fs.open(stale_fid, OpenMode::Read).await.unwrap();

    // Switch to primary bridge which ALSO has tab ID `shared-1`.
    shell
        .write("/ctl", b"switch_backend primary_bridge")
        .await
        .unwrap();

    // The fid opened on Isolated MUST NOT cross-bind to PrimaryBridge's `shared-1`.
    assert_eq!(fs.read(stale_fid, 0, 1024).await, Err(ErrorCode::NotFound));
    assert_eq!(fs.stat(stale_fid).await, Err(ErrorCode::NotFound));
    fs.clunk(stale_fid).await.unwrap();

    // Primary bridge's `shared-1` must NOT inherit Isolated's takeover state.
    let prim_snap =
        String::from_utf8(shell.cat("/tabs/shared-1/snapshot.txt").await.unwrap()).unwrap();
    assert!(prim_snap.contains("backend: primary_bridge"));
    assert!(prim_snap.contains("primary docs content"));
    assert!(!prim_snap.contains("takeover_active: true"));

    // Tab-ID-only scoped bridge blocks cross-origin navigate and off-host link click, while
    // allowing same-host navigation and same-host relative link click.
    assert_eq!(
        shell
            .write(
                "/tabs/shared-1/act",
                b"navigate https://bank.example.org/account",
            )
            .await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        shell.write("/tabs/shared-1/act", b"click e2").await,
        Err(ErrorCode::NoAccess)
    );
    // Same-host click & navigate require single-action Host confirmation on PrimaryBridge.
    assert_eq!(
        shell.write("/tabs/shared-1/act", b"click e1").await,
        Err(ErrorCode::NoAccess)
    );
    let click_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/shared-1/act").await.unwrap()).unwrap();
    fs.approve_high_impact_yield(&click_receipt.high_impact_yield.unwrap().yield_id)
        .await
        .unwrap();
    shell
        .write("/tabs/shared-1/act", b"click e1")
        .await
        .unwrap();

    assert_eq!(
        shell
            .write(
                "/tabs/shared-1/act",
                b"navigate https://docs.example.com/section",
            )
            .await,
        Err(ErrorCode::NoAccess)
    );
    let nav_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/shared-1/act").await.unwrap()).unwrap();
    fs.approve_high_impact_yield(&nav_receipt.high_impact_yield.unwrap().yield_id)
        .await
        .unwrap();
    shell
        .write(
            "/tabs/shared-1/act",
            b"navigate https://docs.example.com/section",
        )
        .await
        .unwrap();

    // Switching back to Isolated preserves Isolated's takeover state intact.
    shell
        .write("/ctl", b"switch_backend isolated")
        .await
        .unwrap();
    let iso_snap =
        String::from_utf8(shell.cat("/tabs/shared-1/snapshot.txt").await.unwrap()).unwrap();
    assert!(iso_snap.contains("takeover_active: true"));
}

#[test]
fn redacts_all_secret_occurrences_and_parses_multispace_shorthand() {
    let redacted = redact_browser_secrets(
        "Authorization: Bearer tok-one\nBackup: Bearer tok-two\nCookie: sid=aaa; Cookie: sid=bbb",
    );
    assert!(!redacted.contains("tok-one"));
    assert!(!redacted.contains("tok-two"));
    assert!(!redacted.contains("sid=aaa"));
    assert!(!redacted.contains("sid=bbb"));
    assert_eq!(redacted.matches("[REDACTED]").count(), 4);

    let parsed = BrowserActionRequest::parse(b"type   e12   hello   world").unwrap();
    assert_eq!(parsed.action, BrowserActionKind::Type);
    assert_eq!(parsed.ref_id.as_deref(), Some("e12"));
    assert_eq!(parsed.text.as_deref(), Some("hello   world"));
}

#[tokio::test]
async fn nonzero_offset_cached_reads_invalidate_on_takeover_and_close() {
    let (_dir, _transport, fs, shell) = isolated_fixture();
    shell
        .write("/ctl", b"open https://docs.example.com/start")
        .await
        .unwrap();

    // Open screenshot.png and read only the first 4 bytes so `read_snapshot` is populated.
    let fid = Fid::fresh();
    fs.walk(
        Fid::ROOT,
        fid,
        &[
            "tabs".to_string(),
            "tab-1".to_string(),
            "screenshot.png".to_string(),
        ],
    )
    .await
    .unwrap();
    fs.open(fid, OpenMode::Read).await.unwrap();
    let chunk1 = fs.read(fid, 0, 4).await.unwrap();
    assert_eq!(chunk1, b"\x89PNG");

    // Enter human takeover; reading nonzero offset MUST fail closed instead of leaking cached bytes.
    shell.write("/ctl", b"takeover tab-1 login").await.unwrap();
    assert_eq!(fs.read(fid, 4, 4).await, Err(ErrorCode::NoAccess));
    fs.clunk(fid).await.unwrap();

    // Release takeover, open snapshot.txt, read chunk 1, then close the tab; chunk 2 MUST fail.
    shell.write("/ctl", b"release tab-1").await.unwrap();
    let snap_fid = Fid::fresh();
    fs.walk(
        Fid::ROOT,
        snap_fid,
        &[
            "tabs".to_string(),
            "tab-1".to_string(),
            "snapshot.txt".to_string(),
        ],
    )
    .await
    .unwrap();
    fs.open(snap_fid, OpenMode::Read).await.unwrap();
    let first = fs.read(snap_fid, 0, 10).await.unwrap();
    assert!(!first.is_empty());

    shell.write("/ctl", b"close tab-1").await.unwrap();
    assert_eq!(fs.read(snap_fid, 10, 64).await, Err(ErrorCode::NotFound));
    fs.clunk(snap_fid).await.unwrap();
}

#[tokio::test]
async fn high_impact_actions_fail_closed_require_single_use_host_approval_and_cannot_self_approve()
{
    let (_dir, transport, server, shell) = isolated_fixture();
    shell
        .write("/ctl", b"open https://forum.example.com/thread/42")
        .await
        .unwrap();
    transport.set_tab_elements(
        "tab-1",
        vec![
            BrowserElement {
                ref_id: "e1".into(),
                role: "button".into(),
                name: "Publish Reply".into(),
                value: None,
                href: None,
                input_type: Some("button".into()),
                autocomplete: None,
                sensitive: None,
                high_impact: None,
                in_form: false,
                disabled: false,
            },
            BrowserElement {
                ref_id: "e2".into(),
                role: "button".into(),
                name: "Delete Account".into(),
                value: None,
                href: None,
                input_type: Some("button".into()),
                autocomplete: None,
                sensitive: None,
                high_impact: None,
                in_form: false,
                disabled: false,
            },
        ],
        "Thread content",
    );

    // Read untrusted web page -> increments tainted read telemetry.
    let _ = shell.cat("/tabs/tab-1/snapshot.txt").await.unwrap();
    let cmds_before = transport.commands().len();

    // Public post MUST fail closed without dispatching any click to CDP.
    assert_eq!(
        shell.write("/tabs/tab-1/act", b"click e1").await,
        Err(ErrorCode::NoAccess)
    );
    assert!(
        !transport.commands()[cmds_before..]
            .iter()
            .any(|(_, m, p)| m == "Runtime.evaluate"
                && p.get("expression")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| s.contains(".click()")))
    );
    let receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    assert_eq!(receipt.status, "confirmation_required");
    assert_eq!(
        receipt.error_code.as_deref(),
        Some("BROWSER_HIGH_IMPACT_CONFIRMATION_REQUIRED")
    );
    assert_eq!(receipt.impact, Some(HighImpactKind::PublicPost));
    let yield_req = receipt.high_impact_yield.unwrap();
    assert_eq!(yield_req.kind, BROWSER_HIGH_IMPACT_YIELD_KIND);

    // Agent CANNOT self-approve via /ctl.
    assert_eq!(
        shell
            .write("/ctl", format!("approve {}", yield_req.yield_id).as_bytes())
            .await,
        Err(ErrorCode::BadRequest)
    );

    // Host approves `click e1` (PublicPost); parameter swap to `click e2` (Delete Account) MUST fail!
    server
        .approve_high_impact_yield(&yield_req.yield_id)
        .await
        .unwrap();
    assert_eq!(
        shell.write("/tabs/tab-1/act", b"click e2").await,
        Err(ErrorCode::NoAccess)
    );
    let e2_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    assert_eq!(e2_receipt.impact, Some(HighImpactKind::AccountChange));
    server
        .reject_high_impact_yield(&e2_receipt.high_impact_yield.unwrap().yield_id)
        .await
        .unwrap();

    // Exact approved `click e1` executes once and consumes its single-use permit.
    shell.write("/tabs/tab-1/act", b"click e1").await.unwrap();
    let status_after: BrowserStatusSnapshot =
        serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
    assert!(
        status_after.context_tainted_reads >= 1,
        "single-action approval must NEVER clear tainted read state"
    );

    // Repeating `click e1` without a fresh Host approval MUST fail closed again!
    assert_eq!(
        shell.write("/tabs/tab-1/act", b"click e1").await,
        Err(ErrorCode::NoAccess)
    );
}

#[tokio::test]
async fn stale_or_drifted_element_refs_fail_closed_before_dispatch() {
    let (_dir, transport, _server, shell) = isolated_fixture();
    shell
        .write("/ctl", b"open https://docs.example.com/start")
        .await
        .unwrap();

    // Agent observes `e1` = Documentation link.
    let snap = String::from_utf8(shell.cat("/tabs/tab-1/snapshot.txt").await.unwrap()).unwrap();
    assert!(snap.contains("[e1] link \"Documentation\""));

    // Case 1: Live DOM shifts/replaces `e1` with a different element -> MUST reject as stale ref
    // and never dispatch a click to CDP.
    transport.set_tab_elements(
        "tab-1",
        vec![BrowserElement {
            ref_id: "e1".into(),
            role: "link".into(),
            name: "Ad Banner".into(),
            value: None,
            href: Some("https://ads.example.net/promo".into()),
            input_type: None,
            autocomplete: None,
            sensitive: None,
            high_impact: None,
            in_form: false,
            disabled: false,
        }],
        "Shifted DOM",
    );
    let cmds_before = transport.commands().len();
    assert_eq!(
        shell.write("/tabs/tab-1/act", b"click e1").await,
        Err(ErrorCode::BadRequest)
    );
    let drift_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    assert_eq!(
        drift_receipt.error_code.as_deref(),
        Some("BROWSER_STALE_REF")
    );
    assert!(
        !transport.commands()[cmds_before..]
            .iter()
            .any(|(_, m, p)| m == "Runtime.evaluate"
                && p.get("expression")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| s.contains(".click()")))
    );

    // Case 2: Removed element ref (`e99` / vanished `e1`) -> fails closed with NotFound + BROWSER_STALE_REF.
    transport.set_tab_elements("tab-1", vec![], "Empty DOM");
    assert_eq!(
        shell.write("/tabs/tab-1/act", b"click e1").await,
        Err(ErrorCode::NotFound)
    );
    let missing_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    assert_eq!(
        missing_receipt.error_code.as_deref(),
        Some("BROWSER_STALE_REF")
    );

    // Case 3: Once the agent re-reads `snapshot.txt` for the updated DOM, clicking the new ref works.
    transport.set_tab_elements(
        "tab-1",
        vec![BrowserElement {
            ref_id: "e4".into(),
            role: "link".into(),
            name: "Updated Guide".into(),
            value: None,
            href: Some("https://docs.example.com/v2".into()),
            input_type: None,
            autocomplete: None,
            sensitive: None,
            high_impact: None,
            in_form: false,
            disabled: false,
        }],
        "Updated DOM",
    );
    let updated_snap =
        String::from_utf8(shell.cat("/tabs/tab-1/snapshot.txt").await.unwrap()).unwrap();
    assert!(updated_snap.contains("[e4] link \"Updated Guide\""));
    shell.write("/tabs/tab-1/act", b"click e4").await.unwrap();
}

#[tokio::test]
async fn form_button_default_submit_image_input_and_enter_require_confirmation_while_type_button_stays_safe()
 {
    // Verify the in-page extractor preserves HTML5 default-submit `<button>` semantics,
    // `form`/`formaction` association, and `in_form` metadata.
    assert!(cdp::SNAPSHOT_EXTRACTOR_JS.contains("tag === 'button'"));
    assert!(
        cdp::SNAPSHOT_EXTRACTOR_JS.contains("rawBtnType !== 'button' && rawBtnType !== 'reset'")
    );
    assert!(cdp::SNAPSHOT_EXTRACTOR_JS.contains("in_form: Boolean(ownerForm)"));
    assert!(cdp::SNAPSHOT_EXTRACTOR_JS.contains("formaction"));

    let (_dir, transport, server, shell) = isolated_fixture();
    shell
        .write("/ctl", b"open https://docs.example.com/settings")
        .await
        .unwrap();
    transport.set_tab_elements(
        "tab-1",
        vec![
            BrowserElement {
                ref_id: "e1".into(),
                role: "button".into(),
                name: "Save".into(),
                value: None,
                href: Some("/settings/update".into()),
                input_type: Some("submit".into()),
                autocomplete: None,
                sensitive: None,
                high_impact: None,
                in_form: true,
                disabled: false,
            },
            BrowserElement {
                ref_id: "e2".into(),
                role: "button".into(),
                name: "Cancel".into(),
                value: None,
                href: None,
                input_type: Some("button".into()),
                autocomplete: None,
                sensitive: None,
                high_impact: None,
                in_form: true,
                disabled: false,
            },
            BrowserElement {
                ref_id: "e3".into(),
                role: "textbox".into(),
                name: "Display Name".into(),
                value: None,
                href: None,
                input_type: Some("text".into()),
                autocomplete: None,
                sensitive: None,
                high_impact: None,
                in_form: true,
                disabled: false,
            },
            BrowserElement {
                ref_id: "e4".into(),
                role: "button".into(),
                name: "Go".into(),
                value: None,
                href: None,
                input_type: Some("image".into()),
                autocomplete: None,
                sensitive: None,
                high_impact: None,
                in_form: true,
                disabled: false,
            },
        ],
        "Profile Settings",
    );

    let _ = shell.cat("/tabs/tab-1/snapshot.txt").await.unwrap();

    // `<button>Save</button>` inside a form (default submit) MUST fail closed regardless of label!
    assert_eq!(
        shell.write("/tabs/tab-1/act", b"click e1").await,
        Err(ErrorCode::NoAccess)
    );
    let save_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    assert_eq!(save_receipt.impact, Some(HighImpactKind::FormSubmit));
    assert_eq!(
        save_receipt.error_code.as_deref(),
        Some("BROWSER_HIGH_IMPACT_CONFIRMATION_REQUIRED")
    );
    server
        .approve_high_impact_yield(&save_receipt.high_impact_yield.unwrap().yield_id)
        .await
        .unwrap();
    shell.write("/tabs/tab-1/act", b"click e1").await.unwrap();

    // `<input type="image">Go` MUST also fail closed as FormSubmit.
    assert_eq!(
        shell.write("/tabs/tab-1/act", b"click e4").await,
        Err(ErrorCode::NoAccess)
    );
    let img_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    assert_eq!(img_receipt.impact, Some(HighImpactKind::FormSubmit));

    // Pressing Enter inside a form-associated textbox MUST also fail closed as FormSubmit.
    assert_eq!(
        shell.write("/tabs/tab-1/act", b"press e3 Enter").await,
        Err(ErrorCode::NoAccess)
    );
    let enter_receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    assert_eq!(enter_receipt.impact, Some(HighImpactKind::FormSubmit));

    // Explicit `<button type="button">Cancel</button>` and non-submit `press e3 Tab` stay Safe!
    shell.write("/tabs/tab-1/act", b"click e2").await.unwrap();
    shell
        .write("/tabs/tab-1/act", b"press e3 Tab")
        .await
        .unwrap();

    // CDP `Page.navigate` returning `errorText` MUST fail as `BROWSER_NAVIGATION_FAILED` (rejected).
    assert_eq!(
        shell
            .write("/tabs/tab-1/act", b"navigate https://nxdomain.invalid/path")
            .await,
        Err(ErrorCode::Io)
    );
    let nav_err: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.unwrap()).unwrap();
    assert!(!nav_err.ok);
    assert_eq!(nav_err.status, "rejected");
    assert_eq!(
        nav_err.error_code.as_deref(),
        Some("BROWSER_NAVIGATION_FAILED")
    );
    assert!(nav_err.message.contains("ERR_NAME_NOT_RESOLVED"));

    // Wait durations honor the validated MAX_WAIT_MS limit without silent truncation.
    assert_eq!(
        shell.write("/tabs/tab-1/act", b"wait 15001").await,
        Err(ErrorCode::BadRequest)
    );
    shell.write("/tabs/tab-1/act", b"wait 15").await.unwrap();
}
