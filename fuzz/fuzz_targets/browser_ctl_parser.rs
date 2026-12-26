#![no_main]

use std::sync::{Arc, OnceLock};

use alan_ap::{ErrorCode, Fid, FileServer, OpenMode};
use alan_service_manager::browserfs::{
    BackendActionResult, BackendTabSummary, BrowserActionRequest, BrowserBackend,
    BrowserBackendError, BrowserBackendKind, BrowserDownloadEntry, BrowserElement, BrowserFs,
    BrowserTabSnapshot, BrowserViewportHint, TakeoverReason, classify_action_impact,
    classify_element_high_impact, classify_element_sensitivity, classify_page_sensitivity,
    domain_matches_host, normalize_bridge_domain, redact_browser_secrets, sanitize_url_for_record,
    valid_download_name, valid_element_ref, valid_tab_id, validate_browser_url,
    validate_loopback_endpoint_url, verify_browser_confirm_mac, verify_browser_release_mac,
};
use async_trait::async_trait;
use libfuzzer_sys::fuzz_target;

fn shared_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("build fuzz tokio runtime")
    })
}

struct FuzzBrowserBackend;

#[async_trait]
impl BrowserBackend for FuzzBrowserBackend {
    fn active_backend(&self) -> BrowserBackendKind {
        BrowserBackendKind::Isolated
    }

    fn profile_isolated(&self) -> bool {
        true
    }

    fn profile_mode_label(&self) -> &'static str {
        "isolated"
    }

    async fn list_tabs(&self) -> Result<Vec<BackendTabSummary>, BrowserBackendError> {
        Ok(vec![BackendTabSummary {
            id: "tab-1".to_string(),
            url: "https://example.test/".to_string(),
            title: "Fuzz Tab".to_string(),
            backend: BrowserBackendKind::Isolated,
            loading: false,
            target_id: None,
        }])
    }

    async fn open_tab(&self, url: &str) -> Result<BackendTabSummary, BrowserBackendError> {
        Ok(BackendTabSummary {
            id: "tab-2".to_string(),
            url: url.to_string(),
            title: "Opened".to_string(),
            backend: BrowserBackendKind::Isolated,
            loading: false,
            target_id: None,
        })
    }

    async fn close_tab(&self, _tab_id: &str) -> Result<(), BrowserBackendError> {
        Ok(())
    }

    async fn snapshot_tab(&self, tab_id: &str) -> Result<BrowserTabSnapshot, BrowserBackendError> {
        Ok(BrowserTabSnapshot {
            tab_id: tab_id.to_string(),
            url: "https://example.test/".to_string(),
            title: "Fuzz Tab".to_string(),
            backend: BrowserBackendKind::Isolated,
            elements: vec![BrowserElement {
                ref_id: "e1".to_string(),
                role: "button".to_string(),
                name: "Continue".to_string(),
                value: None,
                href: None,
                input_type: None,
                autocomplete: None,
                sensitive: None,
                high_impact: None,
                in_form: false,
                disabled: false,
            }],
            page_text_excerpt: String::new(),
            detected_sensitive: None,
        })
    }

    async fn screenshot_tab(&self, _tab_id: &str) -> Result<Vec<u8>, BrowserBackendError> {
        Ok(Vec::new())
    }

    async fn perform_action(
        &self,
        _tab_id: &str,
        _action: &BrowserActionRequest,
    ) -> Result<BackendActionResult, BrowserBackendError> {
        Ok(BackendActionResult {
            url: "https://example.test/".to_string(),
            title: "Fuzz Tab".to_string(),
            message: "ok".to_string(),
        })
    }

    async fn begin_takeover(
        &self,
        tab_id: &str,
        _reason: TakeoverReason,
    ) -> Result<BrowserViewportHint, BrowserBackendError> {
        Ok(BrowserViewportHint::for_tab(
            tab_id,
            BrowserBackendKind::Isolated,
            None,
            "Fuzz Tab",
        ))
    }

    async fn release_takeover(&self, _tab_id: &str) -> Result<(), BrowserBackendError> {
        Ok(())
    }

    async fn list_downloads(&self) -> Result<Vec<BrowserDownloadEntry>, BrowserBackendError> {
        Ok(Vec::new())
    }

    async fn read_download(
        &self,
        _name: &str,
        _offset: u64,
        _count: u32,
    ) -> Result<Vec<u8>, BrowserBackendError> {
        Err(BrowserBackendError::new(
            ErrorCode::NotFound,
            "NOT_FOUND",
            "no downloads in fuzz backend",
        ))
    }
}

fuzz_target!(|data: &[u8]| {
    if data.len() > 16 * 1024 {
        return;
    }

    // 1. Pure action request parser + redaction invariant.
    if let Ok(req) = BrowserActionRequest::parse(data) {
        let _ = req.safe_summary();
        let dbg = format!("{req:?}");
        if req.text.is_some() {
            assert!(
                dbg.contains("[REDACTED]"),
                "BrowserActionRequest Debug must redact typed text"
            );
        }
        let _ = classify_action_impact(&req, None, BrowserBackendKind::Isolated);
    }

    // 2. Pure URL, domain, identifier, surface, and HMAC verification helpers.
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = BrowserBackendKind::parse(text);
        let _ = TakeoverReason::parse(text);
        let _ = valid_tab_id(text);
        let _ = valid_element_ref(text);
        let _ = valid_download_name(text);

        if let Ok(url) = validate_browser_url(text) {
            assert!(
                url.starts_with("http://") || url.starts_with("https://"),
                "validate_browser_url accepted non-http(s) URL: {url}"
            );
        }
        if let Ok(endpoint) = validate_loopback_endpoint_url(text) {
            let host = endpoint.host_str().unwrap_or("");
            assert!(
                matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]"),
                "validate_loopback_endpoint_url accepted non-loopback host: {host}"
            );
        }

        let _ = normalize_bridge_domain(text);
        let _ = domain_matches_host(text, "sub.example.com");
        let _ = sanitize_url_for_record(text);
        let _ = redact_browser_secrets(text);
        let _ = classify_element_sensitivity(text, text, Some(text), Some(text), Some(text));
        let _ = classify_element_high_impact(text, text, Some(text));
        let _ = classify_page_sensitivity(text, text, &[]);

        let key = [0x5au8; 32];
        let _ = verify_browser_confirm_mac(&key, text, true, text);
        let _ = verify_browser_release_mac(&key, text, text);
    }

    // 3. Drive live BrowserFs `/ctl` and `/tabs/tab-1/act` commit-on-clunk handlers.
    shared_runtime().block_on(async {
        let fs = BrowserFs::new(Arc::new(FuzzBrowserBackend)).with_host_confirm_key([0x5au8; 32]);

        if fs
            .walk(Fid::ROOT, Fid::new(1), &["ctl".to_string()])
            .await
            .is_ok()
        {
            if fs.open(Fid::new(1), OpenMode::Write).await.is_ok() {
                let _ = fs.write(Fid::new(1), 0, data).await;
            }
            let _ = fs.clunk(Fid::new(1)).await;
        }

        if fs
            .walk(
                Fid::ROOT,
                Fid::new(2),
                &["tabs".to_string(), "tab-1".to_string(), "act".to_string()],
            )
            .await
            .is_ok()
        {
            if fs.open(Fid::new(2), OpenMode::Write).await.is_ok() {
                let _ = fs.write(Fid::new(2), 0, data).await;
            }
            let _ = fs.clunk(Fid::new(2)).await;
        }
    });
});
