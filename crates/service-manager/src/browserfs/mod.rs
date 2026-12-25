//! Pure-Rust `browserfs` aP file server projecting `/srv/browser` -> `/mnt/browser`.
//!
//! Namespace tree:
//! - `status`: read-only JSON (backend mode, active tabs, takeover Yield state, primary bridge
//!   policy & visible active indicator, downloads count, last ctl receipt; zero raw host paths)
//! - `ctl`: commit-on-clunk control (`open <url>`, `close <tab_id>`, `takeover <tab_id> [reason]`,
//!   `release <tab_id>`, `switch_backend <isolated|primary_bridge>`)
//! - `tabs/<id>/{meta.json,url,snapshot.txt,screenshot.png,act,events}`:
//!   - `snapshot.txt`: structured DOM/accessibility refs (`[e1]`, `[e2]`, ...) with sensitive
//!     input values unconditionally masked as `[REDACTED]`
//!   - `screenshot.png`: range-readable PNG screenshot (refused during active human takeover)
//!   - `act`: commit-on-clunk ref-based actions (`click`, `type`, `navigate`, `press`, `select`,
//!     `scroll`, `back`, `forward`, `reload`, `submit`, `wait`); triggers human takeover Yield on
//!     login, MFA, CAPTCHA, or payment steps without ever persisting credentials
//!   - `events`: read-only append-only NDJSON `alan_ap::Stream`
//! - `downloads/<name>`: bounded range-readable files inside the Workstation-owned staging dir

mod act;
mod bridge;
pub mod cdp;
mod cdp_scripts;
pub mod cdp_ws;
mod ctl;
pub mod policy;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_regression;
#[cfg(test)]
mod tests_security;
mod tree;
pub mod types;

use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, RwLock};

use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat, WireError,
    export_file_server,
};
use async_trait::async_trait;
use tokio::io::{AsyncBufRead, AsyncWrite, BufReader};
use tokio::sync::Mutex;

pub use act::{
    BROWSER_HOST_CONFIRM_KEY_ENV, compute_browser_confirm_mac, compute_browser_release_mac,
    generate_browser_confirm_key, parse_browser_confirm_key_hex, verify_browser_confirm_mac,
    verify_browser_release_mac,
};
use bridge::PrimaryBridgeSlot;
pub use cdp::{CdpBrowserBackend, CdpTargetInfo, CdpTransport};
pub use cdp_ws::{IsolatedChromiumConfig, WsCdpTransport, resolve_chromium_binary};
pub use policy::{
    PrimaryBridgeIndicator, PrimaryBridgePolicy, PrimaryBridgeStatus, build_high_impact_yield,
    build_takeover_yield, classify_action_impact, classify_element_high_impact,
    classify_element_sensitivity, classify_page_sensitivity, domain_matches_host,
    normalize_bridge_domain, redact_browser_secrets, resolve_browser_storage_dirs,
    sanitize_url_for_record, validate_browser_url, validate_isolated_profile_dir,
    validate_loopback_endpoint_url,
};
use tree::{BrowserFid, FsState, Node, encode_pretty_json, join_lines, slice_bytes};
pub use types::{
    ActionImpact, BROWSER_HIGH_IMPACT_YIELD_KIND, BROWSER_MOUNT_PATH, BROWSER_SRV_HANDLE,
    BROWSER_TAKEOVER_YIELD_KIND, BackendActionResult, BackendTabSummary, BrowserActionKind,
    BrowserActionReceipt, BrowserActionRequest, BrowserBackend, BrowserBackendError,
    BrowserBackendKind, BrowserCtlReceipt, BrowserDownloadEntry, BrowserElement,
    BrowserStatusSnapshot, BrowserTabEvent, BrowserTabMeta, BrowserTabSnapshot,
    BrowserViewportHint, HighImpactKind, HighImpactYieldRequest, MAX_ACT_BYTES, MAX_CTL_BYTES,
    MAX_DOWNLOAD_BYTES, MAX_OPEN_TABS, MAX_SCREENSHOT_BYTES, SensitiveSurfaceKind, StatusTabEntry,
    TakeoverReason, TakeoverStatusSummary, TakeoverYieldRequest, valid_download_name,
    valid_element_ref, valid_tab_id,
};

/// Workstation browser aP [`FileServer`] backed by an isolated [`BrowserBackend`] and an
/// optional, opt-in scoped primary-browser relay.
pub struct BrowserFs<B: BrowserBackend> {
    isolated: Arc<B>,
    primary_bridge: Option<PrimaryBridgeSlot<B>>,
    active_backend: RwLock<BrowserBackendKind>,
    pending_tab_opens: [Arc<AtomicUsize>; 2],
    host_confirm_key: Option<[u8; 32]>,
    state: Mutex<FsState>,
}

impl<B: BrowserBackend> BrowserFs<B> {
    /// Construct a `BrowserFs` deferring mount-level `ReadOnly` vs `ReadWrite` gating to Kernel `Access`.
    pub fn new(isolated: Arc<B>) -> Self {
        Self::with_read_only(isolated, false)
    }

    /// Construct a `BrowserFs` with an explicit local read-only clamp.
    pub fn with_read_only(isolated: Arc<B>, read_only: bool) -> Self {
        Self::with_primary_bridge(isolated, None, read_only)
    }

    /// Construct a `BrowserFs` starting strictly on `isolated` with an optional, default-off
    /// operator-scoped primary browser relay.
    pub fn with_primary_bridge(
        isolated: Arc<B>,
        primary_bridge: Option<(Arc<B>, PrimaryBridgePolicy)>,
        read_only: bool,
    ) -> Self {
        Self {
            isolated,
            primary_bridge: primary_bridge
                .map(|(relay, policy)| PrimaryBridgeSlot::new(relay, policy)),
            active_backend: RwLock::new(BrowserBackendKind::Isolated),
            pending_tab_opens: [Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0))],
            host_confirm_key: None,
            state: Mutex::new(FsState::new(read_only)),
        }
    }

    /// Configure the Host-only per-launch HMAC key authenticating `/ctl confirm_yield` commands
    /// delivered from `FileserverManager` into a confined `browser-fileserver` subprocess.
    pub fn with_host_confirm_key(mut self, key: [u8; 32]) -> Self {
        self.host_confirm_key = Some(key);
        self
    }

    pub(super) fn pending_open_counter(&self, backend: BrowserBackendKind) -> &Arc<AtomicUsize> {
        match backend {
            BrowserBackendKind::Isolated => &self.pending_tab_opens[0],
            BrowserBackendKind::PrimaryBridge => &self.pending_tab_opens[1],
        }
    }

    /// Access the underlying isolated backend handle.
    pub fn backend(&self) -> &Arc<B> {
        &self.isolated
    }

    pub(super) async fn sync_tabs_for(
        &self,
        backend: BrowserBackendKind,
    ) -> Result<Vec<BackendTabSummary>, ErrorCode> {
        let epoch_before = self.state.lock().await.tab_mutation_epoch;
        match self.backend_list_tabs(backend).await {
            Ok(tabs) => {
                let evicted_takeovers = {
                    let mut state = self.state.lock().await;
                    // Only evict missing tabs when no concurrent open/close/takeover mutation
                    // occurred while the CDP target list was in flight, preventing stale snapshots
                    // from erasing newly opened tabs or unreleased takeover locks.
                    let allow_eviction = state.tab_mutation_epoch == epoch_before;
                    let evicted = state.sync_backend_tabs(tabs.clone(), backend, allow_eviction);
                    state.last_error = None;
                    evicted
                };
                for tab_id in evicted_takeovers {
                    let _ = self.backend_release_takeover(backend, &tab_id).await;
                }
                Ok(tabs)
            }
            Err(err) => {
                let mut state = self.state.lock().await;
                state.last_error = Some(err.to_string());
                state.bump(&Node::Status);
                Err(err.code)
            }
        }
    }

    pub(super) async fn ensure_visible_tab(
        &self,
        backend: BrowserBackendKind,
        tab_id: &str,
    ) -> Result<(), ErrorCode> {
        if !valid_tab_id(tab_id) || self.active_backend() != backend {
            return Err(ErrorCode::NotFound);
        }
        let tabs = self.sync_tabs_for(backend).await?;
        if self.active_backend() == backend && tabs.iter().any(|t| t.id == tab_id) {
            Ok(())
        } else {
            Err(ErrorCode::NotFound)
        }
    }

    fn active_bridge_indicator(&self) -> Option<PrimaryBridgeIndicator> {
        let status = self.primary_bridge_status();
        status.indicator.visible.then_some(status.indicator)
    }

    pub(super) async fn emit_tab_event(
        &self,
        backend: BrowserBackendKind,
        tab_id: &str,
        kind: &str,
        summary: impl Into<String>,
        takeover_yield: Option<TakeoverYieldRequest>,
        high_impact_yield: Option<HighImpactYieldRequest>,
    ) {
        let indicator = self.active_bridge_indicator();
        let key = (backend, tab_id.to_string());
        let prepared = {
            let mut state = self.state.lock().await;
            state.tabs.get_mut(&key).map(|tab| {
                tab.prepare_event(kind, summary, takeover_yield, high_impact_yield, indicator)
            })
        };
        if let Some((bytes, stream)) = prepared
            && !bytes.is_empty()
        {
            stream.append(&bytes).await;
        }
    }

    pub(super) async fn enter_takeover(
        &self,
        backend: BrowserBackendKind,
        tab_id: &str,
        reason: TakeoverReason,
    ) -> Result<TakeoverYieldRequest, ErrorCode> {
        let hint = match self.backend_begin_takeover(backend, tab_id, reason).await {
            Ok(hint) => hint,
            Err(err) => {
                let mut state = self.state.lock().await;
                state.last_error = Some(err.to_string());
                state.bump(&Node::Status);
                return Err(err.code);
            }
        };
        let key = (backend, tab_id.to_string());
        let (yield_req, prepared_event) = {
            let mut state = self.state.lock().await;
            let indicator = self.active_bridge_indicator();
            let tab = state.tabs.get_mut(&key).ok_or(ErrorCode::NotFound)?;
            let yield_req = build_takeover_yield(
                tab_id,
                reason,
                &tab.summary.url,
                &tab.summary.title,
                tab.summary.backend,
                hint,
            );
            tab.takeover = Some(yield_req.clone());
            tab.revision = tab.revision.saturating_add(1);
            let event = tab.prepare_event(
                "takeover_requested",
                format!("human takeover requested ({})", reason.as_str()),
                Some(yield_req.clone()),
                None,
                indicator,
            );
            state.active_takeovers.insert(key, yield_req.clone());
            state.bump_tab_mutation_epoch();
            state.bump_tab(backend, tab_id);
            (yield_req, event)
        };
        if !prepared_event.0.is_empty() {
            prepared_event.1.append(&prepared_event.0).await;
        }
        Ok(yield_req)
    }

    async fn resolve_child(&self, node: &Node, name: &str) -> Result<Node, ErrorCode> {
        match node {
            Node::Root => match name {
                "status" => Ok(Node::Status),
                "ctl" => Ok(Node::Ctl),
                "tabs" => Ok(Node::TabsDir),
                "downloads" => Ok(Node::DownloadsDir),
                _ => Err(ErrorCode::NotFound),
            },
            Node::TabsDir => {
                let active_backend = self.active_backend();
                self.ensure_visible_tab(active_backend, name).await?;
                Ok(Node::TabDir(active_backend, name.to_string()))
            }
            Node::TabDir(backend, tab_id) => match name {
                "meta.json" => Ok(Node::TabMeta(*backend, tab_id.clone())),
                "url" => Ok(Node::TabUrl(*backend, tab_id.clone())),
                "snapshot.txt" => Ok(Node::TabSnapshot(*backend, tab_id.clone())),
                "screenshot.png" => Ok(Node::TabScreenshot(*backend, tab_id.clone())),
                "act" => Ok(Node::TabAct(*backend, tab_id.clone())),
                "events" => Ok(Node::TabEvents(*backend, tab_id.clone())),
                _ => Err(ErrorCode::NotFound),
            },
            Node::DownloadsDir => {
                if !valid_download_name(name) {
                    return Err(ErrorCode::NotFound);
                }
                let entries = self
                    .backend_list_downloads(self.active_backend())
                    .await
                    .map_err(|e| e.code)?;
                entries
                    .iter()
                    .any(|entry| entry.name == name)
                    .then(|| Node::DownloadFile(name.to_string()))
                    .ok_or(ErrorCode::NotFound)
            }
            _ => Err(ErrorCode::NotDirectory),
        }
    }

    async fn computed_bytes(&self, node: &Node) -> Result<Vec<u8>, ErrorCode> {
        if let Some(static_bytes) = node.static_bytes() {
            return Ok(static_bytes.to_vec());
        }
        match node {
            Node::Status => {
                let active_backend = self.active_backend();
                let _ = self.sync_tabs_for(active_backend).await;
                let downloads_count = self
                    .backend_list_downloads(active_backend)
                    .await
                    .map(|v| v.len())
                    .unwrap_or(0);
                let active_backend = self.active_backend();
                let profile_mode = self.profile_mode_label();
                let profile_isolated = self.profile_isolated();
                let bridge_status = self.primary_bridge_status();
                let snapshot = self.state.lock().await.status_snapshot(
                    active_backend,
                    profile_mode,
                    profile_isolated,
                    bridge_status,
                    downloads_count,
                );
                encode_pretty_json(&snapshot)
            }
            Node::TabsDir => {
                let active_backend = self.active_backend();
                let _ = self.sync_tabs_for(active_backend).await?;
                let ids = self.state.lock().await.visible_tab_ids(active_backend);
                Ok(join_lines(ids))
            }
            Node::TabMeta(backend, tab_id) => {
                self.ensure_visible_tab(*backend, tab_id).await?;
                let indicator = self.active_bridge_indicator();
                let key = (*backend, tab_id.clone());
                let state = self.state.lock().await;
                let tab = state.tabs.get(&key).ok_or(ErrorCode::NotFound)?;
                encode_pretty_json(&tab.meta(indicator))
            }
            Node::TabUrl(backend, tab_id) => {
                self.ensure_visible_tab(*backend, tab_id).await?;
                let key = (*backend, tab_id.clone());
                let mut state = self.state.lock().await;
                state.context_tainted_reads = state.context_tainted_reads.saturating_add(1);
                let tab = state.tabs.get(&key).ok_or(ErrorCode::NotFound)?;
                Ok(format!("{}\n", sanitize_url_for_record(&tab.summary.url)).into_bytes())
            }
            Node::TabSnapshot(backend, tab_id) => {
                self.ensure_visible_tab(*backend, tab_id).await?;
                let key = (*backend, tab_id.clone());
                // Refuse DOM scraping while live human takeover is active so credentials or
                // payment data being entered by the user never cross into AgentFS or Tape.
                if let Some(yield_req) = self
                    .state
                    .lock()
                    .await
                    .tabs
                    .get(&key)
                    .and_then(|t| t.takeover.clone())
                {
                    let notice = format!(
                        "tab: {tab_id}\ntakeover_active: true\nreason: {}\nyield_id: {}\ncredential_isolation: direct_human_viewport_only\nstatus: DOM inspection paused while human completes sensitive step in live browser viewport.\n",
                        yield_req.reason.as_str(),
                        yield_req.yield_id,
                    );
                    return Ok(notice.into_bytes());
                }
                let snapshot = self
                    .backend_snapshot_tab(*backend, tab_id)
                    .await
                    .map_err(|err| err.code)?
                    .sanitized();
                // Revalidate backend, scope, and takeover state AFTER capture completes so an
                // in-flight DOM snapshot never leaks across concurrent takeover, tab close, or
                // primary-bridge revocation.
                if self.active_backend() != *backend {
                    return Err(ErrorCode::NotFound);
                }
                if *backend == BrowserBackendKind::PrimaryBridge {
                    self.ensure_visible_tab(*backend, tab_id).await?;
                }
                let indicator = self.active_bridge_indicator();
                let rendered = snapshot.render_text(indicator.as_ref());
                let mut state = self.state.lock().await;
                let Some(tab) = state.tabs.get_mut(&key) else {
                    return Err(ErrorCode::NotFound);
                };
                if let Some(yield_req) = tab.takeover.clone() {
                    let notice = format!(
                        "tab: {tab_id}\ntakeover_active: true\nreason: {}\nyield_id: {}\ncredential_isolation: direct_human_viewport_only\nstatus: DOM inspection paused while human completes sensitive step in live browser viewport.\n",
                        yield_req.reason.as_str(),
                        yield_req.yield_id,
                    );
                    return Ok(notice.into_bytes());
                }
                tab.summary.url = snapshot.url.clone();
                tab.summary.title = snapshot.title.clone();
                tab.sensitive_surface = snapshot.detected_sensitive;
                tab.last_snapshot = Some(snapshot);
                state.context_tainted_reads = state.context_tainted_reads.saturating_add(1);
                state.bump(&Node::Status);
                Ok(rendered.into_bytes())
            }
            Node::TabScreenshot(backend, tab_id) => {
                self.ensure_visible_tab(*backend, tab_id).await?;
                let key = (*backend, tab_id.clone());
                if self
                    .state
                    .lock()
                    .await
                    .tabs
                    .get(&key)
                    .is_some_and(|t| t.takeover.is_some())
                {
                    return Err(ErrorCode::NoAccess);
                }
                let png = self
                    .backend_screenshot_tab(*backend, tab_id)
                    .await
                    .map_err(|err| err.code)?;
                // Revalidate backend, scope, and takeover state AFTER screenshot capture completes
                // so a concurrent takeover or scope revocation cannot leak captured pixels.
                if self.active_backend() != *backend {
                    return Err(ErrorCode::NotFound);
                }
                if *backend == BrowserBackendKind::PrimaryBridge {
                    self.ensure_visible_tab(*backend, tab_id).await?;
                }
                let mut state = self.state.lock().await;
                let Some(tab) = state.tabs.get(&key) else {
                    return Err(ErrorCode::NotFound);
                };
                if tab.takeover.is_some() {
                    return Err(ErrorCode::NoAccess);
                }
                state.context_tainted_reads = state.context_tainted_reads.saturating_add(1);
                state.bump(&Node::Status);
                Ok(png)
            }
            Node::TabAct(backend, tab_id) => {
                self.ensure_visible_tab(*backend, tab_id).await?;
                let key = (*backend, tab_id.clone());
                let receipt = self
                    .state
                    .lock()
                    .await
                    .tabs
                    .get(&key)
                    .and_then(|t| t.last_action_receipt.clone());
                match receipt {
                    Some(r) => encode_pretty_json(&r),
                    None => Ok(
                        b"JSON or shorthand: click <ref> | type <ref> <text> | navigate <url> | press [ref] <key> | select <ref> <val> | submit [ref] | scroll <dy> | back | forward | reload | wait <ms>\n"
                            .to_vec(),
                    ),
                }
            }
            Node::DownloadsDir => {
                let entries = self
                    .backend_list_downloads(self.active_backend())
                    .await
                    .map_err(|e| e.code)?;
                Ok(join_lines(entries.into_iter().map(|e| e.name)))
            }
            Node::DownloadFile(name) => {
                let mut state = self.state.lock().await;
                state.context_tainted_reads = state.context_tainted_reads.saturating_add(1);
                drop(state);
                self.backend_read_download(
                    self.active_backend(),
                    name,
                    0,
                    MAX_DOWNLOAD_BYTES as u32,
                )
                .await
                .map_err(|e| e.code)
            }
            Node::TabEvents(_, _) => Err(ErrorCode::Unsupported),
            _ => unreachable!("handled by static_bytes"),
        }
    }

    async fn commit_write(&self, node: Node, bytes: Vec<u8>) -> Result<(), ErrorCode> {
        if self.state.lock().await.read_only {
            return Err(ErrorCode::NoAccess);
        }
        match node {
            Node::Ctl => self.commit_ctl(&bytes).await,
            Node::TabAct(backend, tab_id) => self.commit_act(backend, &tab_id, &bytes).await,
            _ => Err(ErrorCode::Unsupported),
        }
    }

    /// Revalidate tab visibility, backend match, and takeover isolation before serving remaining
    /// nonzero-offset chunks from an already-open observation fid.
    async fn validate_cached_read(&self, fid: Fid, node: &Node) -> Result<(), ErrorCode> {
        let tab_target = match node {
            Node::TabDir(b, id)
            | Node::TabMeta(b, id)
            | Node::TabUrl(b, id)
            | Node::TabSnapshot(b, id)
            | Node::TabScreenshot(b, id)
            | Node::TabAct(b, id) => Some((*b, id.as_str())),
            _ => None,
        };
        let Some((backend, tab_id)) = tab_target else {
            return Ok(());
        };
        if let Err(code) = self.ensure_visible_tab(backend, tab_id).await {
            if let Some(f) = self.state.lock().await.fids.get_mut(&fid) {
                f.read_snapshot = None;
            }
            return Err(code);
        }
        if matches!(node, Node::TabSnapshot(_, _) | Node::TabScreenshot(_, _)) {
            let mut state = self.state.lock().await;
            let current_version = state.qid(node).version;
            let in_takeover = state
                .tabs
                .get(&(backend, tab_id.to_string()))
                .is_some_and(|t| t.takeover.is_some());
            let version_changed = state
                .fids
                .get(&fid)
                .is_some_and(|f| f.read_snapshot_version != current_version);
            if in_takeover && (matches!(node, Node::TabScreenshot(_, _)) || version_changed) {
                if let Some(f) = state.fids.get_mut(&fid) {
                    f.read_snapshot = None;
                }
                return Err(ErrorCode::NoAccess);
            }
        }
        Ok(())
    }
}

#[async_trait]
impl<B: BrowserBackend + 'static> FileServer for BrowserFs<B> {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let mut node = {
            let state = self.state.lock().await;
            if newfid == Fid::ROOT || state.fids.contains_key(&newfid) {
                return Err(ErrorCode::BadRequest);
            }
            state.node_of(fid)?
        };
        for name in names {
            node = self.resolve_child(&node, name).await?;
        }
        let mut state = self.state.lock().await;
        if newfid == Fid::ROOT || state.fids.contains_key(&newfid) {
            return Err(ErrorCode::BadRequest);
        }
        let qid = state.qid(&node);
        state.fids.insert(newfid, BrowserFid::at(node));
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        let mut state = self.state.lock().await;
        if fid == Fid::ROOT {
            if !matches!(mode, OpenMode::Read) {
                return Err(ErrorCode::NoAccess);
            }
            return Ok(state.qid(&Node::Root));
        }
        if state.fids.get(&fid).is_some_and(|f| f.mode.is_some()) {
            return Err(ErrorCode::BadRequest);
        }
        let node = state.node_of(fid)?;
        if matches!(
            mode,
            OpenMode::Write | OpenMode::WriteExclusive | OpenMode::ReadWrite
        ) && !node.is_writable(state.read_only)
        {
            return Err(ErrorCode::NoAccess);
        }
        let qid = state.qid(&node);
        let f = state.fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
        f.mode = Some(mode);
        Ok(qid)
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let (node, stream) = {
            let state = self.state.lock().await;
            if fid != Fid::ROOT {
                let f = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?;
                if !matches!(f.mode, Some(OpenMode::Read | OpenMode::ReadWrite)) {
                    return Err(ErrorCode::NoAccess);
                }
            }
            let node = state.node_of(fid)?;
            let stream = match &node {
                Node::TabEvents(backend, tab_id) => state
                    .tabs
                    .get(&(*backend, tab_id.clone()))
                    .map(|t| t.events.clone()),
                _ => None,
            };
            (node, stream)
        };
        if let Node::TabEvents(backend, ref tab_id) = node {
            self.ensure_visible_tab(backend, tab_id).await?;
            let stream = stream.ok_or(ErrorCode::NotFound)?;
            return Ok(stream.read(offset, count).await);
        }
        if let Node::DownloadFile(ref name) = node {
            {
                let mut state = self.state.lock().await;
                state.context_tainted_reads = state.context_tainted_reads.saturating_add(1);
            }
            return self
                .backend_read_download(self.active_backend(), name, offset, count)
                .await
                .map_err(|e| e.code);
        }
        if fid == Fid::ROOT {
            let bytes = self.computed_bytes(&node).await?;
            return Ok(slice_bytes(&bytes, offset, count));
        }

        let (need_refresh, at_eof) = {
            let state = self.state.lock().await;
            let f = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            match f.read_snapshot.as_ref() {
                None => (true, false),
                Some(_) if offset == 0 => (true, false),
                Some(cached) => (
                    false,
                    usize::try_from(offset).is_ok_and(|o| o >= cached.len()),
                ),
            }
        };
        if at_eof {
            return Ok(Vec::new());
        }
        if need_refresh {
            let bytes = self.computed_bytes(&node).await?;
            let mut state = self.state.lock().await;
            let version = state.qid(&node).version;
            if let Some(f) = state.fids.get_mut(&fid) {
                f.read_snapshot = Some(bytes);
                f.read_snapshot_version = version;
            } else {
                return Err(ErrorCode::NotFound);
            }
        } else {
            self.validate_cached_read(fid, &node).await?;
        }
        let state = self.state.lock().await;
        let bytes = state
            .fids
            .get(&fid)
            .ok_or(ErrorCode::NotFound)?
            .read_snapshot
            .as_ref()
            .ok_or(ErrorCode::Io)?;
        Ok(slice_bytes(bytes, offset, count))
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        let mut state = self.state.lock().await;
        let read_only = state.read_only;
        let node = state.node_of(fid)?;
        let f = state.fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
        if !matches!(
            f.mode,
            Some(OpenMode::Write | OpenMode::WriteExclusive | OpenMode::ReadWrite)
        ) {
            return Err(ErrorCode::NoAccess);
        }
        if !node.is_writable(read_only) {
            return Err(ErrorCode::Unsupported);
        }
        f.buffer_write(offset, data, node.max_write_bytes())
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let active_backend = self.active_backend();
        let (node, qid, read_only, stream, tab_exists) = {
            let state = self.state.lock().await;
            let node = state.node_of(fid)?;
            let qid = state.qid(&node);
            let stream = match &node {
                Node::TabEvents(backend, tab_id) if *backend == active_backend => state
                    .tabs
                    .get(&(*backend, tab_id.clone()))
                    .map(|t| t.events.clone()),
                _ => None,
            };
            let tab_exists = match &node {
                Node::TabSnapshot(backend, tab_id)
                | Node::TabScreenshot(backend, tab_id)
                | Node::TabUrl(backend, tab_id) => {
                    *backend == active_backend
                        && state.tabs.contains_key(&(*backend, tab_id.clone()))
                }
                _ => true,
            };
            (node, qid, state.read_only, stream, tab_exists)
        };
        let length = match (&node, stream) {
            (Node::TabEvents(backend, tab_id), Some(stream)) => {
                self.ensure_visible_tab(*backend, tab_id).await?;
                stream.len().await
            }
            (Node::TabEvents(_, _), None) => return Err(ErrorCode::NotFound),
            (Node::DownloadFile(name), _) => {
                let entries = self
                    .backend_list_downloads(active_backend)
                    .await
                    .map_err(|e| e.code)?;
                entries
                    .iter()
                    .find(|e| &e.name == name)
                    .map(|e| e.size_bytes)
                    .ok_or(ErrorCode::NotFound)?
            }
            (Node::TabSnapshot(_, _) | Node::TabScreenshot(_, _) | Node::TabUrl(_, _), _) => {
                if !tab_exists {
                    return Err(ErrorCode::NotFound);
                }
                0
            }
            _ if qid.kind == FileKind::Dir => 0,
            _ => self.computed_bytes(&node).await?.len() as u64,
        };
        Ok(Stat {
            name: String::new(),
            qid,
            length,
            executable: false,
            writable: node.is_writable(read_only),
        })
    }

    async fn create(
        &self,
        _fid: Fid,
        _newfid: Fid,
        _name: &str,
        _kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(());
        }
        let f = self
            .state
            .lock()
            .await
            .fids
            .remove(&fid)
            .ok_or(ErrorCode::NotFound)?;
        if f.wrote
            && !f.write_failed
            && matches!(
                f.mode,
                Some(OpenMode::Write | OpenMode::WriteExclusive | OpenMode::ReadWrite)
            )
        {
            self.commit_write(f.node, f.write_buf).await?;
        }
        Ok(())
    }
}

/// Export `server` over arbitrary async reader/writer streams using aP wire framing.
pub async fn serve_io<B, R, W>(
    server: Arc<BrowserFs<B>>,
    reader: R,
    writer: W,
) -> Result<(), WireError>
where
    B: BrowserBackend + 'static,
    R: AsyncBufRead + Send + Unpin + 'static,
    W: AsyncWrite + Unpin,
{
    let file_server: Arc<dyn FileServer> = server;
    export_file_server(file_server, reader, writer).await
}

/// Export `server` over process stdio using framed aP wire transport.
pub async fn serve_stdio<B: BrowserBackend + 'static>(
    server: Arc<BrowserFs<B>>,
) -> Result<(), WireError> {
    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    serve_io(server, stdin, stdout).await
}
