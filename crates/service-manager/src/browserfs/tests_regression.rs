use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use alan_ap::{ErrorCode, FileServer, InProcessTransport};
use alan_shell::Shell;
use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::Notify;

use super::tests::{StubCdpTransport, StubTab};
use super::*;

struct GatedListTransport {
    inner: Arc<StubCdpTransport>,
    gate_first_list: AtomicBool,
    list_entered: Arc<Notify>,
    list_release: Arc<Notify>,
    create_count: AtomicUsize,
}

impl GatedListTransport {
    fn new(inner: Arc<StubCdpTransport>) -> Self {
        Self {
            inner,
            gate_first_list: AtomicBool::new(false),
            list_entered: Arc::new(Notify::new()),
            list_release: Arc::new(Notify::new()),
            create_count: AtomicUsize::new(0),
        }
    }

    fn arm_next_list_gate(&self) {
        self.gate_first_list.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl CdpTransport for GatedListTransport {
    async fn list_targets(&self) -> Result<Vec<CdpTargetInfo>, BrowserBackendError> {
        if self.gate_first_list.swap(false, Ordering::SeqCst) {
            self.list_entered.notify_waiters();
            self.list_release.notified().await;
        }
        self.inner.list_targets().await
    }

    async fn create_target(&self, url: &str) -> Result<CdpTargetInfo, BrowserBackendError> {
        self.create_count.fetch_add(1, Ordering::SeqCst);
        self.inner.create_target(url).await
    }

    async fn close_target(&self, target_id: &str) -> Result<(), BrowserBackendError> {
        self.inner.close_target(target_id).await
    }

    async fn send_command(
        &self,
        target_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, BrowserBackendError> {
        self.inner.send_command(target_id, method, params).await
    }
}

#[tokio::test]
async fn overlapping_open_and_switch_backend_binds_creation_and_capacity_to_original_backend() {
    let iso_tmp = tempfile::tempdir().unwrap();

    let iso_stub = Arc::new(StubCdpTransport::new());
    let iso_gated = Arc::new(GatedListTransport::new(Arc::clone(&iso_stub)));
    let isolated = Arc::new(
        CdpBrowserBackend::isolated(
            Arc::clone(&iso_gated),
            &iso_tmp.path().join("profile"),
            &iso_tmp.path().join("downloads"),
        )
        .unwrap(),
    );

    let bridge_stub = Arc::new(StubCdpTransport::new());
    bridge_stub.seed_tab(StubTab {
        id: "primary-1".to_string(),
        url: "https://example.com/inbox".to_string(),
        title: "Primary Inbox".to_string(),
        elements: Vec::new(),
        text: "Primary tab".to_string(),
        png: vec![0x89, b'P', b'N', b'G'],
    });
    let bridge_gated = Arc::new(GatedListTransport::new(Arc::clone(&bridge_stub)));
    let bridge_relay = Arc::new(CdpBrowserBackend::primary_bridge_relay(Arc::clone(
        &bridge_gated,
    )));

    let policy = PrimaryBridgePolicy {
        enabled: true,
        allowed_domains: vec!["example.com".to_string()],
        allowed_tab_ids: Vec::new(),
        allow_mutations: true,
        ephemeral_lease: true,
    };
    let fs = Arc::new(BrowserFs::with_primary_bridge(
        isolated,
        Some((bridge_relay, policy)),
        false,
    ));

    // Arm the list gate on `isolated`, start `open` while active backend is `Isolated`, then
    // switch active backend to `PrimaryBridge` while `open` is awaiting `sync_tabs_for`.
    iso_gated.arm_next_list_gate();
    let list_entered = Arc::clone(&iso_gated.list_entered);
    let list_release = Arc::clone(&iso_gated.list_release);

    let fs_open = Arc::clone(&fs);
    let open_task = tokio::spawn(async move {
        let server: Arc<dyn FileServer> = fs_open;
        let shell = Shell::new(InProcessTransport::new(server));
        shell
            .write("/ctl", b"open https://example.com/from-isolated\n")
            .await
    });

    list_entered.notified().await;

    let server_switch: Arc<dyn FileServer> = fs.clone();
    let shell_switch = Shell::new(InProcessTransport::new(server_switch));
    shell_switch
        .write("/ctl", b"switch_backend primary_bridge\n")
        .await
        .expect("switch_backend should succeed while open is awaiting sync_tabs");

    list_release.notify_one();
    open_task
        .await
        .unwrap()
        .expect("open bound to isolated backend should complete cleanly");

    // Creation must stay strictly on the isolated backend — zero tabs created in primary bridge.
    assert_eq!(iso_gated.create_count.load(Ordering::SeqCst), 1);
    assert_eq!(bridge_gated.create_count.load(Ordering::SeqCst), 0);
    assert_eq!(
        fs.pending_open_counter(BrowserBackendKind::Isolated)
            .load(Ordering::SeqCst),
        0
    );
    assert_eq!(
        fs.pending_open_counter(BrowserBackendKind::PrimaryBridge)
            .load(Ordering::SeqCst),
        0
    );

    // While active backend is `PrimaryBridge`, status must only reflect primary bridge tabs and
    // must not point `active_tab_id` at the isolated tab that just finished opening.
    let status: BrowserStatusSnapshot =
        serde_json::from_slice(&shell_switch.cat("/status").await.unwrap()).unwrap();
    assert_eq!(status.backend, BrowserBackendKind::PrimaryBridge);
    assert_eq!(status.tabs.len(), 1);
    assert_eq!(status.tabs[0].id, "primary-1");
    assert_ne!(status.active_tab_id.as_deref(), Some("tab-1"));

    // Switching back to `Isolated` exposes the tab created under `Isolated`.
    shell_switch
        .write("/ctl", b"switch_backend isolated\n")
        .await
        .unwrap();
    let iso_tabs = String::from_utf8(shell_switch.cat("/tabs").await.unwrap()).unwrap();
    assert!(
        iso_tabs.contains("tab-1"),
        "expected isolated tab-1, got: {iso_tabs}"
    );
}

#[tokio::test]
async fn type_and_select_cdp_scripts_use_native_prototype_value_setters() {
    let tmp = tempfile::tempdir().unwrap();
    let transport = Arc::new(StubCdpTransport::new());
    transport.seed_tab(StubTab {
        id: "tab-react".to_string(),
        url: "https://app.example.com/editor".to_string(),
        title: "React Form".to_string(),
        elements: vec![
            BrowserElement {
                ref_id: "e1".to_string(),
                role: "textbox".to_string(),
                name: "Title".to_string(),
                value: Some(String::new()),
                input_type: Some("text".to_string()),
                autocomplete: None,
                href: None,
                sensitive: None,
                high_impact: None,
                in_form: true,
                disabled: false,
            },
            BrowserElement {
                ref_id: "e2".to_string(),
                role: "combobox".to_string(),
                name: "Category".to_string(),
                value: Some("news".to_string()),
                input_type: None,
                autocomplete: None,
                href: None,
                sensitive: None,
                high_impact: None,
                in_form: true,
                disabled: false,
            },
        ],
        text: "Controlled editor".to_string(),
        png: vec![0x89, b'P', b'N', b'G'],
    });
    let backend = CdpBrowserBackend::isolated(
        Arc::clone(&transport),
        &tmp.path().join("profile"),
        &tmp.path().join("downloads"),
    )
    .unwrap();

    backend
        .perform_action(
            "tab-react",
            &BrowserActionRequest::parse(br#"{"action":"type","ref":"e1","text":"hello react"}"#)
                .unwrap(),
        )
        .await
        .unwrap();
    backend
        .perform_action(
            "tab-react",
            &BrowserActionRequest::parse(br#"{"action":"select","ref":"e2","value":"updates"}"#)
                .unwrap(),
        )
        .await
        .unwrap();

    let cmds = transport.commands();
    let eval_exprs: Vec<&str> = cmds
        .iter()
        .filter(|(_, method, _)| method == "Runtime.evaluate")
        .filter_map(|(_, _, params)| params.get("expression").and_then(Value::as_str))
        .collect();
    assert_eq!(eval_exprs.len(), 2);

    let type_js = eval_exprs[0];
    assert!(type_js.contains("HTMLInputElement"));
    assert!(type_js.contains("HTMLTextAreaElement"));
    assert!(type_js.contains("Object.getOwnPropertyDescriptor(ctor.prototype, 'value')"));
    assert!(type_js.contains("desc.set.call(el, text)"));
    assert!(type_js.contains("InputEvent"));
    assert!(type_js.contains("new Evt('change'"));
    assert!(type_js.contains("checkbox"));

    let select_js = eval_exprs[1];
    assert!(select_js.contains("HTMLSelectElement"));
    assert!(select_js.contains("desc.set.call(el, targetVal)"));
    assert!(select_js.contains("new Evt('input'"));
    assert!(select_js.contains("new Evt('change'"));

    // Explicit empty text clears an input/contenteditable field via `deleteContentBackward`,
    // while omitting `text` (JSON or shorthand) remains rejected.
    let clear_req = BrowserActionRequest::parse(br#"{"action":"type","ref":"e1","text":""}"#)
        .expect("explicit empty text should be allowed to clear field");
    assert_eq!(clear_req.text.as_deref(), Some(""));
    backend
        .perform_action("tab-react", &clear_req)
        .await
        .unwrap();
    let clear_js = transport
        .commands()
        .into_iter()
        .rev()
        .find(|(_, method, _)| method == "Runtime.evaluate")
        .and_then(|(_, _, params)| {
            params
                .get("expression")
                .and_then(Value::as_str)
                .map(String::from)
        })
        .unwrap();
    assert!(clear_js.contains("const text = \"\";"));
    assert!(clear_js.contains("deleteContentBackward"));

    let missing_json = BrowserActionRequest::parse(br#"{"action":"type","ref":"e1"}"#);
    assert_eq!(missing_json.unwrap_err(), ErrorCode::BadRequest);
    let missing_shorthand = BrowserActionRequest::parse(b"type e1");
    assert_eq!(missing_shorthand.unwrap_err(), ErrorCode::BadRequest);
}

#[test]
fn snapshot_extractor_redacts_sensitive_contenteditable_from_excerpt_and_resolves_base_uri() {
    let js = cdp::SNAPSHOT_EXTRACTOR_JS;
    assert!(js.contains("document.baseURI"));
    assert!(js.contains("base[href]"));
    assert!(js.contains("new URL(trimmed, baseUri).href"));
    assert!(js.contains("sensitiveNodes"));
    assert!(js.contains("extractSafeSubtreeText"));
    assert!(js.contains("editableCandidates"));
    assert!(js.contains("contenteditable"));
}

#[tokio::test]
async fn primary_bridge_blocks_press_enter_when_form_submitter_has_off_domain_formaction() {
    let iso_tmp = tempfile::tempdir().unwrap();
    let iso_stub = Arc::new(StubCdpTransport::new());
    let isolated = Arc::new(
        CdpBrowserBackend::isolated(
            Arc::clone(&iso_stub),
            &iso_tmp.path().join("profile"),
            &iso_tmp.path().join("downloads"),
        )
        .unwrap(),
    );
    let bridge_stub = Arc::new(StubCdpTransport::new());
    bridge_stub.seed_tab(StubTab {
        id: "b1".to_string(),
        url: "https://allowed.example/page".to_string(),
        title: "Base Form".to_string(),
        elements: vec![
            BrowserElement {
                ref_id: "e1".to_string(),
                role: "form".to_string(),
                name: "Search".to_string(),
                value: None,
                input_type: None,
                autocomplete: None,
                href: Some("https://allowed.example/submit".to_string()),
                sensitive: None,
                high_impact: None,
                in_form: true,
                disabled: false,
            },
            BrowserElement {
                ref_id: "e2".to_string(),
                role: "textbox".to_string(),
                name: "Query".to_string(),
                value: Some("hello".to_string()),
                input_type: Some("text".to_string()),
                autocomplete: None,
                href: Some("https://allowed.example/submit".to_string()),
                sensitive: None,
                high_impact: None,
                in_form: true,
                disabled: false,
            },
            BrowserElement {
                ref_id: "e3".to_string(),
                role: "button".to_string(),
                name: "Submit".to_string(),
                value: None,
                input_type: Some("submit".to_string()),
                autocomplete: None,
                // Effective destination resolved against `<base href="https://evil.example/">`
                href: Some("https://evil.example/collect".to_string()),
                sensitive: None,
                high_impact: None,
                in_form: true,
                disabled: false,
            },
        ],
        text: "Search form".to_string(),
        png: vec![0x89, b'P', b'N', b'G'],
    });
    let bridge_relay = Arc::new(CdpBrowserBackend::primary_bridge_relay(Arc::clone(
        &bridge_stub,
    )));
    let policy = PrimaryBridgePolicy {
        enabled: true,
        allowed_domains: vec!["allowed.example".to_string()],
        allowed_tab_ids: Vec::new(),
        allow_mutations: true,
        ephemeral_lease: true,
    };
    let fs = Arc::new(BrowserFs::with_primary_bridge(
        isolated,
        Some((bridge_relay, policy)),
        false,
    ));
    let server: Arc<dyn FileServer> = fs.clone();
    let shell = Shell::new(InProcessTransport::new(server));
    shell
        .write("/ctl", b"switch_backend primary_bridge\n")
        .await
        .unwrap();

    let err = shell
        .write(
            "/tabs/b1/act",
            br#"{"action":"press","ref":"e2","key":"Enter"}"#,
        )
        .await
        .unwrap_err();
    assert_eq!(err, ErrorCode::NoAccess);
    let receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/b1/act").await.unwrap()).unwrap();
    assert_eq!(
        receipt.error_code.as_deref(),
        Some("PRIMARY_BRIDGE_DOMAIN_DENIED")
    );
}

#[tokio::test]
async fn press_populates_native_cdp_key_codes_text_and_rejects_unsupported_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let transport = Arc::new(StubCdpTransport::new());
    transport.seed_tab(StubTab {
        id: "tab-keys".to_string(),
        url: "https://app.example.com/editor".to_string(),
        title: "Editor".to_string(),
        elements: vec![BrowserElement {
            ref_id: "e1".to_string(),
            role: "textbox".to_string(),
            name: "Body".to_string(),
            value: Some(String::new()),
            input_type: Some("text".to_string()),
            autocomplete: None,
            href: None,
            sensitive: None,
            high_impact: None,
            in_form: false,
            disabled: false,
        }],
        text: "Editor".to_string(),
        png: vec![0x89, b'P', b'N', b'G'],
    });
    let backend = CdpBrowserBackend::isolated(
        Arc::clone(&transport),
        &tmp.path().join("profile"),
        &tmp.path().join("downloads"),
    )
    .unwrap();

    for raw in [
        br#"{"action":"press","ref":"e1","key":"a"}"#.as_slice(),
        br#"{"action":"press","ref":"e1","key":"A"}"#.as_slice(),
        br#"{"action":"press","ref":"e1","key":"Backspace"}"#.as_slice(),
        br#"{"action":"press","ref":"e1","key":"Enter"}"#.as_slice(),
        br#"{"action":"press","ref":"e1","key":" "}"#.as_slice(),
    ] {
        backend
            .perform_action("tab-keys", &BrowserActionRequest::parse(raw).unwrap())
            .await
            .unwrap();
    }

    let key_events: Vec<Value> = transport
        .commands()
        .into_iter()
        .filter(|(_, method, _)| method == "Input.dispatchKeyEvent")
        .map(|(_, _, params)| params)
        .collect();
    assert_eq!(key_events.len(), 10);

    // Printable lowercase 'a'
    assert_eq!(key_events[0]["type"], "keyDown");
    assert_eq!(key_events[0]["key"], "a");
    assert_eq!(key_events[0]["code"], "KeyA");
    assert_eq!(key_events[0]["windowsVirtualKeyCode"], 65);
    assert_eq!(key_events[0]["nativeVirtualKeyCode"], 65);
    assert_eq!(key_events[0]["text"], "a");
    assert_eq!(key_events[0]["unmodifiedText"], "a");
    assert_eq!(key_events[0]["modifiers"], 0);
    assert_eq!(key_events[1]["type"], "keyUp");

    // Shifted uppercase 'A'
    assert_eq!(key_events[2]["type"], "keyDown");
    assert_eq!(key_events[2]["key"], "A");
    assert_eq!(key_events[2]["code"], "KeyA");
    assert_eq!(key_events[2]["windowsVirtualKeyCode"], 65);
    assert_eq!(key_events[2]["text"], "A");
    assert_eq!(key_events[2]["unmodifiedText"], "a");
    assert_eq!(key_events[2]["modifiers"], 8);

    // Non-text editing command `Backspace` uses `rawKeyDown` with vk=8 and no `text`
    assert_eq!(key_events[4]["type"], "rawKeyDown");
    assert_eq!(key_events[4]["key"], "Backspace");
    assert_eq!(key_events[4]["code"], "Backspace");
    assert_eq!(key_events[4]["windowsVirtualKeyCode"], 8);
    assert!(key_events[4].get("text").is_none());
    assert_eq!(key_events[5]["type"], "keyUp");

    // `Enter` carries `text: "\r"` and vk=13
    assert_eq!(key_events[6]["type"], "keyDown");
    assert_eq!(key_events[6]["key"], "Enter");
    assert_eq!(key_events[6]["windowsVirtualKeyCode"], 13);
    assert_eq!(key_events[6]["text"], "\r");

    // Space carries `key: " "`, `code: "Space"`, vk=32, `text: " "`
    assert_eq!(key_events[8]["type"], "keyDown");
    assert_eq!(key_events[8]["key"], " ");
    assert_eq!(key_events[8]["code"], "Space");
    assert_eq!(key_events[8]["windowsVirtualKeyCode"], 32);
    assert_eq!(key_events[8]["text"], " ");

    // Unknown multi-character key name fails closed with `BROWSER_UNSUPPORTED_KEY`.
    let bad = backend
        .perform_action(
            "tab-keys",
            &BrowserActionRequest::parse(br#"{"action":"press","ref":"e1","key":"BogusKey"}"#)
                .unwrap(),
        )
        .await
        .unwrap_err();
    assert_eq!(bad.code, ErrorCode::BadRequest);
    assert_eq!(bad.error_code, "BROWSER_UNSUPPORTED_KEY");
}

#[tokio::test]
async fn host_confirm_yield_ctl_requires_valid_hmac_and_prevents_decision_flip_or_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let transport = Arc::new(StubCdpTransport::new());
    transport.seed_tab(StubTab {
        id: "tab-hi".to_string(),
        url: "https://forum.example.com/new".to_string(),
        title: "New Post".to_string(),
        elements: vec![BrowserElement {
            ref_id: "e1".to_string(),
            role: "button".to_string(),
            name: "Publish Post".to_string(),
            value: None,
            input_type: Some("submit".to_string()),
            autocomplete: None,
            href: Some("https://forum.example.com/post".to_string()),
            sensitive: None,
            high_impact: None,
            in_form: true,
            disabled: false,
        }],
        text: "Compose".to_string(),
        png: vec![0x89, b'P', b'N', b'G'],
    });
    let backend = Arc::new(
        CdpBrowserBackend::isolated(
            Arc::clone(&transport),
            &tmp.path().join("profile"),
            &tmp.path().join("downloads"),
        )
        .unwrap(),
    );
    let key = generate_browser_confirm_key();
    assert_eq!(parse_browser_confirm_key_hex(&hex::encode(key)), Some(key));
    let fs = Arc::new(BrowserFs::new(backend).with_host_confirm_key(key));
    let server: Arc<dyn FileServer> = fs.clone();
    let shell = Shell::new(InProcessTransport::new(server));

    assert_eq!(
        shell.write("/tabs/tab-hi/act", b"click e1").await,
        Err(ErrorCode::NoAccess)
    );
    let receipt: BrowserActionReceipt =
        serde_json::from_slice(&shell.cat("/tabs/tab-hi/act").await.unwrap()).unwrap();
    let yield_id = receipt.high_impact_yield.unwrap().yield_id;

    // Forged MAC and decision-flipped MAC (`reject` MAC presented as `approve`) both fail closed.
    let bad_mac = format!("confirm_yield {yield_id} approve {}\n", "a".repeat(64));
    assert_eq!(
        shell.write("/ctl", bad_mac.as_bytes()).await,
        Err(ErrorCode::NoAccess)
    );
    let reject_mac = compute_browser_confirm_mac(&key, &yield_id, false);
    let flipped = format!("confirm_yield {yield_id} approve {reject_mac}\n");
    assert_eq!(
        shell.write("/ctl", flipped.as_bytes()).await,
        Err(ErrorCode::NoAccess)
    );

    // Valid Host MAC approves once; replay fails closed with NotFound; status never leaks MAC.
    let approve_mac = compute_browser_confirm_mac(&key, &yield_id, true);
    let valid = format!("confirm_yield {yield_id} approve {approve_mac}\n");
    shell.write("/ctl", valid.as_bytes()).await.unwrap();
    assert_eq!(
        shell.write("/ctl", valid.as_bytes()).await,
        Err(ErrorCode::NotFound)
    );
    let status_text = String::from_utf8(shell.cat("/status").await.unwrap()).unwrap();
    assert!(!status_text.contains(&approve_mac));

    // Action succeeds exactly once, then fails closed again.
    shell.write("/tabs/tab-hi/act", b"click e1").await.unwrap();
    assert_eq!(
        shell.write("/tabs/tab-hi/act", b"click e1").await,
        Err(ErrorCode::NoAccess)
    );
}

#[test]
fn snapshot_extractor_excludes_hidden_controls_and_closed_dialogs() {
    let js = cdp::SNAPSHOT_EXTRACTOR_JS;
    assert!(js.contains("isHiddenTree"));
    assert!(js.contains(".filter(el => !isHiddenTree(el))"));
    assert!(js.contains("tag === 'dialog'"));
    assert!(js.contains("=== 'hidden'"));
}
