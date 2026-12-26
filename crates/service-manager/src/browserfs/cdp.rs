//! CDP-backed [`BrowserBackend`] projecting tabs, DOM snapshots, screenshots, actions,
//! and isolated staged downloads.

use std::collections::BTreeSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use alan_ap::ErrorCode;
use async_trait::async_trait;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) use super::cdp_scripts::SNAPSHOT_EXTRACTOR_JS;
use super::cdp_scripts::{CdpKeyDescriptor, build_select_element_js, build_type_element_js};
use super::policy::{
    redact_browser_secrets, sanitize_url_for_record, validate_browser_url,
    validate_isolated_profile_dir,
};
use super::types::{
    BackendActionResult, BackendTabSummary, BrowserActionKind, BrowserActionRequest,
    BrowserBackend, BrowserBackendError, BrowserBackendKind, BrowserDownloadEntry, BrowserElement,
    BrowserTabSnapshot, BrowserViewportHint, MAX_DOWNLOAD_BYTES, MAX_SCREENSHOT_BYTES,
    MAX_SNAPSHOT_ELEMENTS, MAX_SNAPSHOT_TEXT_CHARS, MAX_WAIT_MS, TakeoverReason,
    valid_download_name,
};

const MAX_DOWNLOAD_CHUNK_BYTES: usize = 1024 * 1024;

/// Metadata for one CDP page target from `/json/list` or `/json/new`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdpTargetInfo {
    pub id: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, rename = "type")]
    pub target_type: String,
    #[serde(default, rename = "webSocketDebuggerUrl")]
    pub web_socket_debugger_url: Option<String>,
}

/// Low-level CDP JSON-RPC & target management transport (real WebSocket or deterministic stub).
#[async_trait]
pub trait CdpTransport: Send + Sync {
    async fn list_targets(&self) -> Result<Vec<CdpTargetInfo>, BrowserBackendError>;
    async fn create_target(&self, url: &str) -> Result<CdpTargetInfo, BrowserBackendError>;
    async fn close_target(&self, target_id: &str) -> Result<(), BrowserBackendError>;
    async fn send_command(
        &self,
        target_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, BrowserBackendError>;
}

/// CDP-backed [`BrowserBackend`] usable for isolated persistent Chromium or primary-bridge relays.
pub struct CdpBrowserBackend<T: CdpTransport> {
    transport: Arc<T>,
    backend_kind: BrowserBackendKind,
    profile_isolated: bool,
    profile_mode: &'static str,
    downloads_dir: Option<PathBuf>,
    active_takeovers: StdMutex<BTreeSet<String>>,
}

impl<T: CdpTransport> CdpBrowserBackend<T> {
    /// Construct an isolated persistent Chromium backend validated outside `~/Library` browser stores.
    pub fn isolated(
        transport: Arc<T>,
        profile_dir: &Path,
        downloads_dir: &Path,
    ) -> Result<Self, BrowserBackendError> {
        let _ = validate_isolated_profile_dir(profile_dir)?;
        let validated_downloads = validate_isolated_profile_dir(downloads_dir)?;
        Ok(Self {
            transport,
            backend_kind: BrowserBackendKind::Isolated,
            profile_isolated: true,
            profile_mode: "workstation_isolated_persistent",
            downloads_dir: Some(validated_downloads),
            active_takeovers: StdMutex::new(BTreeSet::new()),
        })
    }

    /// Construct a relay-backed CDP client intended for passing to [`super::BrowserFs::with_primary_bridge`].
    pub fn primary_bridge_relay(transport: Arc<T>) -> Self {
        Self {
            transport,
            backend_kind: BrowserBackendKind::PrimaryBridge,
            profile_isolated: false,
            profile_mode: "primary_browser_scoped_bridge",
            downloads_dir: None,
            active_takeovers: StdMutex::new(BTreeSet::new()),
        }
    }

    /// Access the underlying CDP transport.
    pub fn transport(&self) -> &Arc<T> {
        &self.transport
    }

    fn require_not_in_takeover(&self, tab_id: &str) -> Result<(), BrowserBackendError> {
        if self
            .active_takeovers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(tab_id)
        {
            return Err(BrowserBackendError::new(
                ErrorCode::NoAccess,
                "BROWSER_TAKEOVER_ACTIVE",
                format!("tab `{tab_id}` is locked in active human takeover"),
            )
            .with_remediation(
                "Complete the sensitive step in the live browser viewport and release takeover first.",
            ));
        }
        Ok(())
    }

    fn resolve_download_file(&self, name: &str) -> Result<PathBuf, BrowserBackendError> {
        if !valid_download_name(name) {
            return Err(BrowserBackendError::new(
                ErrorCode::BadRequest,
                "BROWSER_INVALID_DOWNLOAD_NAME",
                format!("invalid download filename `{name}`"),
            ));
        }
        let dir = self.downloads_dir.as_ref().ok_or_else(|| {
            BrowserBackendError::new(
                ErrorCode::NotFound,
                "BROWSER_DOWNLOADS_UNAVAILABLE",
                "downloads directory is unavailable on this backend",
            )
        })?;
        let candidate = dir.join(name);
        let meta = std::fs::symlink_metadata(&candidate).map_err(|_| {
            BrowserBackendError::new(
                ErrorCode::NotFound,
                "BROWSER_DOWNLOAD_NOT_FOUND",
                format!("download `{name}` not found"),
            )
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(BrowserBackendError::new(
                ErrorCode::NoAccess,
                "BROWSER_DOWNLOAD_SYMLINK_DENIED",
                "symlinks and non-regular files are forbidden in downloads/",
            ));
        }
        if meta.len() > MAX_DOWNLOAD_BYTES as u64 {
            return Err(BrowserBackendError::new(
                ErrorCode::BadRequest,
                "BROWSER_DOWNLOAD_TOO_LARGE",
                "download exceeds maximum 25 MiB limit",
            ));
        }
        let canon_dir = std::fs::canonicalize(dir).map_err(|_| {
            BrowserBackendError::new(
                ErrorCode::NotFound,
                "BROWSER_DOWNLOADS_UNAVAILABLE",
                "downloads directory could not be resolved",
            )
        })?;
        let canon_file = std::fs::canonicalize(&candidate).map_err(|_| {
            BrowserBackendError::new(
                ErrorCode::NotFound,
                "BROWSER_DOWNLOAD_NOT_FOUND",
                format!("download `{name}` not found"),
            )
        })?;
        if canon_file.parent() != Some(canon_dir.as_path()) {
            return Err(BrowserBackendError::new(
                ErrorCode::NoAccess,
                "BROWSER_DOWNLOAD_ESCAPE_DENIED",
                "download path escaped isolated staging directory",
            ));
        }
        Ok(canon_file)
    }
}

#[async_trait]
impl<T: CdpTransport + 'static> BrowserBackend for CdpBrowserBackend<T> {
    fn active_backend(&self) -> BrowserBackendKind {
        self.backend_kind
    }

    fn profile_isolated(&self) -> bool {
        self.profile_isolated
    }

    fn profile_mode_label(&self) -> &'static str {
        self.profile_mode
    }

    async fn list_tabs(&self) -> Result<Vec<BackendTabSummary>, BrowserBackendError> {
        let targets = self.transport.list_targets().await?;
        Ok(targets
            .into_iter()
            .map(|t| BackendTabSummary {
                id: t.id.clone(),
                url: sanitize_url_for_record(&t.url),
                title: t.title,
                backend: self.backend_kind,
                loading: false,
                target_id: Some(t.id),
            })
            .collect())
    }

    async fn open_tab(&self, url: &str) -> Result<BackendTabSummary, BrowserBackendError> {
        let target = self.transport.create_target(url).await?;
        if let Some(downloads_dir) = self.downloads_dir.as_ref() {
            let _ = self
                .transport
                .send_command(
                    &target.id,
                    "Browser.setDownloadBehavior",
                    json!({
                        "behavior": "allow",
                        "downloadPath": downloads_dir.display().to_string(),
                        "eventsEnabled": true
                    }),
                )
                .await;
        }
        Ok(BackendTabSummary {
            id: target.id.clone(),
            url: sanitize_url_for_record(if target.url.is_empty() {
                url
            } else {
                &target.url
            }),
            title: target.title,
            backend: self.backend_kind,
            loading: false,
            target_id: Some(target.id),
        })
    }

    async fn close_tab(&self, tab_id: &str) -> Result<(), BrowserBackendError> {
        self.active_takeovers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(tab_id);
        self.transport.close_target(tab_id).await
    }

    async fn snapshot_tab(&self, tab_id: &str) -> Result<BrowserTabSnapshot, BrowserBackendError> {
        self.require_not_in_takeover(tab_id)?;
        let eval = self
            .transport
            .send_command(
                tab_id,
                "Runtime.evaluate",
                json!({
                    "expression": SNAPSHOT_EXTRACTOR_JS,
                    "returnByValue": true,
                    "awaitPromise": false
                }),
            )
            .await?;
        check_cdp_exception(&eval)?;
        let raw_value = eval
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(eval);

        #[derive(Deserialize)]
        struct RawSnapshot {
            #[serde(default)]
            url: String,
            #[serde(default)]
            title: String,
            #[serde(default)]
            elements: Vec<BrowserElement>,
            #[serde(default)]
            page_text_excerpt: String,
        }

        let parsed: RawSnapshot = serde_json::from_value(raw_value).map_err(|err| {
            BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_SNAPSHOT_DECODE_FAILED",
                format!("failed decoding DOM snapshot from CDP: {err}"),
            )
        })?;
        Ok(BrowserTabSnapshot {
            tab_id: tab_id.to_string(),
            url: parsed.url,
            title: parsed.title,
            backend: self.backend_kind,
            elements: parsed
                .elements
                .into_iter()
                .take(MAX_SNAPSHOT_ELEMENTS)
                .collect(),
            page_text_excerpt: parsed
                .page_text_excerpt
                .chars()
                .take(MAX_SNAPSHOT_TEXT_CHARS)
                .collect(),
            detected_sensitive: None,
        }
        .sanitized())
    }

    async fn screenshot_tab(&self, tab_id: &str) -> Result<Vec<u8>, BrowserBackendError> {
        self.require_not_in_takeover(tab_id)?;
        let resp = self
            .transport
            .send_command(tab_id, "Page.captureScreenshot", json!({ "format": "png" }))
            .await?;
        let encoded = resp.get("data").and_then(Value::as_str).ok_or_else(|| {
            BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_SCREENSHOT_EMPTY",
                "CDP Page.captureScreenshot returned no image data",
            )
        })?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| {
                BrowserBackendError::new(
                    ErrorCode::Io,
                    "BROWSER_SCREENSHOT_DECODE_FAILED",
                    "failed decoding base64 screenshot payload",
                )
            })?;
        if bytes.len() > MAX_SCREENSHOT_BYTES {
            return Err(BrowserBackendError::new(
                ErrorCode::BadRequest,
                "BROWSER_SCREENSHOT_TOO_LARGE",
                "screenshot exceeded 4 MiB ceiling",
            ));
        }
        Ok(bytes)
    }

    async fn perform_action(
        &self,
        tab_id: &str,
        action: &BrowserActionRequest,
    ) -> Result<BackendActionResult, BrowserBackendError> {
        self.require_not_in_takeover(tab_id)?;
        match action.action {
            BrowserActionKind::Navigate => {
                let raw_url = action.url.as_deref().unwrap_or("");
                let target_url = validate_browser_url(raw_url).map_err(|code| {
                    BrowserBackendError::new(
                        code,
                        "BROWSER_INVALID_URL",
                        "navigation target must be a valid http(s) URL without embedded credentials",
                    )
                })?;
                let resp = self
                    .transport
                    .send_command(tab_id, "Page.navigate", json!({ "url": target_url }))
                    .await?;
                if let Some(err_text) = resp
                    .get("errorText")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    return Err(BrowserBackendError::new(
                        ErrorCode::Io,
                        "BROWSER_NAVIGATION_FAILED",
                        format!(
                            "page navigation failed: {}",
                            redact_browser_secrets(err_text)
                        ),
                    ));
                }
            }
            BrowserActionKind::Reload => {
                self.transport
                    .send_command(tab_id, "Page.reload", json!({}))
                    .await?;
            }
            BrowserActionKind::Back | BrowserActionKind::Forward => {
                let expr = if action.action == BrowserActionKind::Back {
                    "window.history.back(); true"
                } else {
                    "window.history.forward(); true"
                };
                let resp = self
                    .transport
                    .send_command(
                        tab_id,
                        "Runtime.evaluate",
                        json!({ "expression": expr, "returnByValue": true }),
                    )
                    .await?;
                check_cdp_exception(&resp)?;
            }
            BrowserActionKind::Scroll => {
                let delta = action.delta_y.unwrap_or(0);
                let resp = self
                    .transport
                    .send_command(
                        tab_id,
                        "Runtime.evaluate",
                        json!({ "expression": format!("window.scrollBy(0, {delta}); true"), "returnByValue": true }),
                    )
                    .await?;
                check_cdp_exception(&resp)?;
            }
            BrowserActionKind::Wait => {
                let ms = action.wait_ms.unwrap_or(250);
                if ms > MAX_WAIT_MS {
                    return Err(BrowserBackendError::new(
                        ErrorCode::BadRequest,
                        "BROWSER_WAIT_TOO_LONG",
                        format!("wait duration {ms}ms exceeds maximum {MAX_WAIT_MS}ms"),
                    ));
                }
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
            BrowserActionKind::Click | BrowserActionKind::Submit => {
                let target_ref = action.ref_id.as_deref().unwrap_or("");
                if target_ref.is_empty() {
                    return Err(BrowserBackendError::new(
                        ErrorCode::NotFound,
                        "BROWSER_REF_NOT_FOUND",
                        "ref not found",
                    ));
                }
                let ref_json = encode_js_string(target_ref)?;
                let is_submit = action.action == BrowserActionKind::Submit;
                let expr = format!(
                    "(() => {{ const r = {ref_json}; const el = document.querySelector('[data-alan-ref=\"' + r + '\"]'); if (!el) return {{ok:false,error:'ref not found'}}; if ({is_submit}) {{ const form = el.tagName === 'FORM' ? el : (el.form && el.tagName !== 'BUTTON' && el.type !== 'submit' ? el.form : null); if (form) {{ form.requestSubmit ? form.requestSubmit() : form.submit(); }} else {{ el.click(); }} }} else {{ el.click(); }} return {{ok:true}}; }})()"
                );
                eval_checked(&*self.transport, tab_id, &expr).await?;
            }
            BrowserActionKind::Type => {
                let ref_json = encode_js_string(action.ref_id.as_deref().unwrap_or(""))?;
                let text_json = encode_js_string(action.text.as_deref().unwrap_or(""))?;
                let expr = build_type_element_js(&ref_json, &text_json);
                eval_checked(&*self.transport, tab_id, &expr).await?;
            }
            BrowserActionKind::Select => {
                let ref_json = encode_js_string(action.ref_id.as_deref().unwrap_or(""))?;
                let val_json = encode_js_string(action.value.as_deref().unwrap_or(""))?;
                let expr = build_select_element_js(&ref_json, &val_json);
                eval_checked(&*self.transport, tab_id, &expr).await?;
            }
            BrowserActionKind::Press => {
                let key_desc = CdpKeyDescriptor::resolve(action.key.as_deref().unwrap_or("Enter"))?;
                if let Some(ref_id) = action.ref_id.as_deref() {
                    let ref_json = encode_js_string(ref_id)?;
                    let focus = format!(
                        "(() => {{ const el = document.querySelector('[data-alan-ref=\"' + {ref_json} + '\"]'); if (!el) return {{ok:false,error:'ref not found'}}; el.focus(); return {{ok:true}}; }})()"
                    );
                    eval_checked(&*self.transport, tab_id, &focus).await?;
                }
                for event in key_desc.to_cdp_events() {
                    self.transport
                        .send_command(tab_id, "Input.dispatchKeyEvent", event)
                        .await?;
                }
            }
        }

        // Best-effort post-action metadata refresh: if the action succeeded on the page (for
        // example closing a tab or triggering a navigation that momentarily drops `/json/list`),
        // never turn a completed mutation into an error that might cause blind retries.
        let summary = self
            .list_tabs()
            .await
            .ok()
            .and_then(|tabs| tabs.into_iter().find(|t| t.id == tab_id));
        let (url, title) = match summary {
            Some(tab) => (tab.url, tab.title),
            None => (
                action
                    .url
                    .as_deref()
                    .map(sanitize_url_for_record)
                    .unwrap_or_default(),
                String::new(),
            ),
        };
        Ok(BackendActionResult {
            url,
            title,
            message: action.safe_summary(),
        })
    }

    async fn begin_takeover(
        &self,
        tab_id: &str,
        reason: TakeoverReason,
    ) -> Result<BrowserViewportHint, BrowserBackendError> {
        let tab = self
            .list_tabs()
            .await?
            .into_iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| {
                BrowserBackendError::new(
                    ErrorCode::NotFound,
                    "BROWSER_TAB_NOT_FOUND",
                    format!("browser tab `{tab_id}` not found"),
                )
            })?;
        let _ = self
            .transport
            .send_command(tab_id, "Page.bringToFront", json!({}))
            .await;
        self.active_takeovers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(tab_id.to_string());
        let window_title = if tab.title.is_empty() {
            format!("Workstation Browser ({})", reason.as_str())
        } else {
            format!("{} — Takeover ({})", tab.title, reason.as_str())
        };
        Ok(BrowserViewportHint::for_tab(
            tab.id,
            self.backend_kind,
            tab.target_id,
            window_title,
        ))
    }

    async fn release_takeover(&self, tab_id: &str) -> Result<(), BrowserBackendError> {
        self.active_takeovers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(tab_id);
        Ok(())
    }

    async fn list_downloads(&self) -> Result<Vec<BrowserDownloadEntry>, BrowserBackendError> {
        let Some(dir) = self.downloads_dir.as_ref() else {
            return Ok(Vec::new());
        };
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let read_dir = std::fs::read_dir(dir).map_err(|err| {
            BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_DOWNLOADS_READ_FAILED",
                format!("failed listing isolated downloads directory: {err}"),
            )
        })?;
        let mut entries = Vec::new();
        for item in read_dir {
            let Ok(entry) = item else { continue };
            let Some(name) = entry.file_name().to_str().map(ToString::to_string) else {
                continue;
            };
            if !valid_download_name(&name) {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            if meta.len() <= MAX_DOWNLOAD_BYTES as u64 {
                entries.push(BrowserDownloadEntry {
                    name,
                    size_bytes: meta.len(),
                });
            }
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    async fn read_download(
        &self,
        name: &str,
        offset: u64,
        count: u32,
    ) -> Result<Vec<u8>, BrowserBackendError> {
        let path = self.resolve_download_file(name)?;
        let mut file = std::fs::File::open(&path).map_err(|err| {
            BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_DOWNLOAD_OPEN_FAILED",
                format!("failed opening download `{name}`: {err}"),
            )
        })?;
        let len = file
            .metadata()
            .map_err(|err| {
                BrowserBackendError::new(
                    ErrorCode::Io,
                    "BROWSER_DOWNLOAD_STAT_FAILED",
                    format!("failed inspecting download `{name}`: {err}"),
                )
            })?
            .len();
        if len > MAX_DOWNLOAD_BYTES as u64 {
            return Err(BrowserBackendError::new(
                ErrorCode::BadRequest,
                "BROWSER_DOWNLOAD_TOO_LARGE",
                "download exceeds maximum 25 MiB limit",
            ));
        }
        if offset >= len || count == 0 {
            return Ok(Vec::new());
        }
        file.seek(SeekFrom::Start(offset)).map_err(|err| {
            BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_DOWNLOAD_SEEK_FAILED",
                format!("failed seeking download `{name}`: {err}"),
            )
        })?;
        let to_read = (count as usize)
            .min(MAX_DOWNLOAD_CHUNK_BYTES)
            .min((len - offset) as usize);
        let mut buf = vec![0u8; to_read];
        let n = file.read(&mut buf).map_err(|err| {
            BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_DOWNLOAD_READ_FAILED",
                format!("failed reading download `{name}`: {err}"),
            )
        })?;
        buf.truncate(n);
        Ok(buf)
    }
}

fn encode_js_string(raw: &str) -> Result<String, BrowserBackendError> {
    serde_json::to_string(raw).map_err(|_| {
        BrowserBackendError::new(
            ErrorCode::BadRequest,
            "BROWSER_ACTION_ENCODE_FAILED",
            "failed serializing browser action argument",
        )
    })
}

fn check_cdp_exception(resp: &Value) -> Result<(), BrowserBackendError> {
    if let Some(exc) = resp.get("exceptionDetails") {
        let msg = exc
            .get("exception")
            .and_then(|e| e.get("description"))
            .and_then(Value::as_str)
            .or_else(|| exc.get("text").and_then(Value::as_str))
            .unwrap_or("uncaught JavaScript exception during CDP evaluation");
        return Err(BrowserBackendError::new(
            ErrorCode::Io,
            "BROWSER_JS_EXCEPTION",
            redact_browser_secrets(msg),
        ));
    }
    Ok(())
}

async fn eval_checked(
    transport: &dyn CdpTransport,
    tab_id: &str,
    expression: &str,
) -> Result<(), BrowserBackendError> {
    let resp = transport
        .send_command(
            tab_id,
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true }),
        )
        .await?;
    check_cdp_exception(&resp)?;
    let val = resp
        .get("result")
        .and_then(|r| r.get("value"))
        .unwrap_or(&resp);
    if val.get("ok").and_then(Value::as_bool) == Some(false) {
        let msg = val
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("element action failed");
        let (code, error_code) = if msg == "ref not found" {
            (ErrorCode::NotFound, "BROWSER_REF_NOT_FOUND")
        } else {
            (ErrorCode::BadRequest, "BROWSER_ACTION_TARGET_UNSUPPORTED")
        };
        return Err(BrowserBackendError::new(
            code,
            error_code,
            redact_browser_secrets(msg),
        ));
    }
    Ok(())
}
