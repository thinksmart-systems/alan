//! `/srv/desktop` -> `/mnt/desktop` aP FileServer mediating GUI observation and Accessibility
//! actuation with `nsh-agent/0.3` semantic preference, per-app allowlists, click-through
//! visible presence overlay, sensitive-surface / taint human Yield gating, and instant Takeover.
//!
//! Namespace tree:
//! - `status`: read-only JSON ([`DesktopStatusSnapshot`])
//! - `ctl`: commit-on-clunk narrowing-only control (`refresh`, `takeover`, `cancel`, `disallow <id>`, `taint`)
//! - `windows/`: directory of visible allowlisted window IDs (`windows/<id>` -> JSON)
//! - `screen`: read-only JSON on-demand screenshot capture (fails closed on secure input or Takeover)
//! - `apps/<id>/{meta.json,snapshot,act,ctl}`: per-app metadata, semantic/AX snapshot,
//!   commit-on-clunk action dispatch, and per-app control

mod actuate;
pub mod nsh_bridge;
pub mod platform;
#[cfg(target_os = "macos")]
pub mod platform_macos;
pub mod policy;
#[cfg(test)]
mod security_tests;
#[cfg(test)]
mod tests;
mod tree;
pub mod types;

use std::sync::Arc;

use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat, WireError,
    export_file_server,
};
use async_trait::async_trait;
use tokio::io::{AsyncBufRead, AsyncWrite, BufReader};
use tokio::sync::{Mutex, watch};

pub use nsh_bridge::{
    DEFAULT_NSH_IPC_TIMEOUT, MAX_NSH_IPC_LINE_BYTES, MemoryNshAgentBridge, NshActEvaluation,
    NshAgentBridge, NshAppDiscoveryManifest, NshBridgeEndpoint, RecordedNshAction,
    UnixNshAgentBridge, build_nsh_act_params, evaluate_nsh_act_result,
    extract_ui_elements_from_nsh_snapshot, redact_nsh_confirm_tokens,
};
pub use platform::{
    DesktopPlatform, MemoryDesktopPlatform, RecordedAccessibilityAction,
    UnavailableDesktopPlatform, default_platform,
};
pub use policy::{
    AppAllowlist, AppCtlCommand, SensitiveSurfaceKind, SensitiveSurfaceMatch, TopCtlCommand,
    action_fingerprint, app_ctl_fingerprint, classify_sensitive_app, classify_sensitive_window,
    normalize_app_key, parse_app_ctl, parse_single_line_ctl, parse_top_ctl, snapshot_fingerprint,
    valid_app_id,
};
pub use types::{
    COMPANION_OVERLAY_WINDOW_TITLE, CancelSnapshot, DesktopActionOutcome, DesktopActionReceipt,
    DesktopActionRequest, DesktopAppDriver, DesktopAppRecord, DesktopBackendError, DesktopBounds,
    DesktopCancelSignal, DesktopFsConfig, DesktopPoint, DesktopScreenCapture, DesktopScreenPayload,
    DesktopSnapshot, DesktopStatusSnapshot, DesktopUiElement, DesktopWindowInfo, DesktopYieldKind,
    DesktopYieldRequirement, MAX_ACT_BYTES, MAX_CTL_BYTES, MAX_SCREEN_CAPTURE_BYTES,
    NSH_AGENT_PROTOCOL_PREFIX, NshActionStep, OverlayState, TakeoverController, TakeoverState,
    TrustedOverlayWindow,
};

use tree::{
    ApprovedYieldGrant, DesktopFid, FsState, Node, encode_pretty_json, join_lines, slice_bytes,
};

/// Canonical `/srv` handle name for `desktopfs`.
pub const DESKTOP_SRV_HANDLE: &str = "desktop";
/// Canonical namespace mount path for `desktopfs`.
pub const DESKTOP_MOUNT_PATH: &str = "/mnt/desktop";

/// Desktop observation and actuation aP [`FileServer`].
///
/// Prefers `nsh-agent/0.3` semantic bridges over OS Accessibility, enforces an explicit
/// per-app allowlist (fail-closed by default), gates sensitive system/credential surfaces
/// and tainted mutations through single-use human Yields, broadcasts click-through overlay
/// state (auto-suspending on secure input), and halts all pending actuation immediately on
/// Takeover.
pub struct DesktopFs {
    platform: Arc<dyn DesktopPlatform>,
    nsh_bridge: Arc<dyn NshAgentBridge>,
    state: Arc<Mutex<FsState>>,
    takeover: TakeoverController,
    overlay_tx: watch::Sender<OverlayState>,
    yields_tx: watch::Sender<Vec<DesktopYieldRequirement>>,
}

impl DesktopFs {
    /// Construct a [`DesktopFs`] wired to `platform`, `nsh_bridge`, and initial host `config`.
    pub fn new(
        platform: Arc<dyn DesktopPlatform>,
        nsh_bridge: Arc<dyn NshAgentBridge>,
        config: DesktopFsConfig,
    ) -> Self {
        let initial_state = FsState::new(config);
        let initial_overlay = initial_state.overlay.clone();
        let (overlay_tx, _overlay_rx) = watch::channel(initial_overlay);
        let (yields_tx, _yields_rx) = watch::channel(Vec::new());
        Self {
            platform,
            nsh_bridge,
            state: Arc::new(Mutex::new(initial_state)),
            takeover: TakeoverController::new(),
            overlay_tx,
            yields_tx,
        }
    }

    /// Access the thread-safe [`TakeoverController`] handle for synchronous global hotkeys.
    pub fn takeover_controller(&self) -> TakeoverController {
        self.takeover.clone()
    }

    /// Subscribe to live click-through [`OverlayState`] transitions (for Phase C3 `Alan.app`).
    pub fn subscribe_overlay(&self) -> watch::Receiver<OverlayState> {
        self.overlay_tx.subscribe()
    }

    /// Subscribe to pending human [`DesktopYieldRequirement`] updates.
    pub fn subscribe_yields(&self) -> watch::Receiver<Vec<DesktopYieldRequirement>> {
        self.yields_tx.subscribe()
    }

    /// Refresh and report whether OS secure input (password field / Touch ID) is currently active.
    pub async fn check_secure_input_active(&self) -> Result<bool, ErrorCode> {
        self.refresh_secure_input().await
    }

    /// Return current discovered desktop applications with allowlist and bundle/display metadata.
    pub async fn discovered_apps(&self) -> Result<Vec<DesktopAppRecord>, ErrorCode> {
        Ok(self.resolve_discovered_apps().await?.0)
    }

    /// Host-only control: add an application ID or bundle ID to the explicit per-app allowlist.
    pub async fn allow_app(&self, app_id: &str) -> Result<String, ErrorCode> {
        let mut state = self.state.lock().await;
        let normalized = state.allowlist.insert(app_id)?;
        state.bump(&Node::AppsDir);
        state.bump(&Node::WindowsDir);
        state.bump(&Node::Status);
        Ok(normalized)
    }

    /// Host-only control: remove an application from the explicit per-app allowlist and cancel
    /// in-flight actuation.
    pub async fn disallow_app(&self, app_id: &str) -> bool {
        let removed = {
            let mut state = self.state.lock().await;
            let removed = state.allowlist.remove(app_id);
            if removed {
                state.invalidate_observation_fids(true);
            }
            state.bump(&Node::AppsDir);
            state.bump(&Node::WindowsDir);
            state.bump(&Node::Status);
            removed
        };
        if removed {
            self.takeover.cancel_in_flight();
            let _ = self.platform.cancel_pending_actuation().await;
        }
        removed
    }

    /// Host-only control: replace the explicit per-app allowlist atomically, cancelling any
    /// in-flight actuation if previously allowlisted apps were removed.
    pub async fn set_allowlist<I, S>(&self, apps: I) -> Result<Vec<String>, ErrorCode>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut next = AppAllowlist::new();
        for app in apps {
            next.insert(app.as_ref())?;
        }
        let list = next.list();
        let removed_any = {
            let mut state = self.state.lock().await;
            let removed_any = state
                .allowlist
                .list()
                .iter()
                .any(|existing| !next.allows(existing, None));
            state.allowlist = next;
            state.invalidate_observation_fids(true);
            state.bump(&Node::AppsDir);
            state.bump(&Node::WindowsDir);
            state.bump(&Node::Status);
            removed_any
        };
        if removed_any {
            self.takeover.cancel_in_flight();
            let _ = self.platform.cancel_pending_actuation().await;
        }
        Ok(list)
    }

    /// Host-only control: set or clear `context_tainted`.
    pub async fn set_context_tainted(&self, tainted: bool) {
        let mut state = self.state.lock().await;
        state.context_tainted = tainted;
        state.bump(&Node::Status);
    }

    /// Immediately engage Takeover halt: cancels every in-flight actuation without waiting for
    /// model turns, calls platform cancellation, and hides the presence overlay.
    pub async fn trigger_takeover(&self, reason: impl Into<String>) -> TakeoverState {
        let reason_str = reason.into();
        let _gen = self.takeover.trigger(reason_str.clone());
        let overlay = {
            let mut state = self.state.lock().await;
            state.invalidate_observation_fids(false);
            state.record_error(format!("takeover active: {reason_str}"));
            state.hide_overlay_for_takeover()
        };
        self.publish_overlay(overlay).await;
        let _ = self.platform.cancel_pending_actuation().await;
        self.takeover.state()
    }

    /// Host-only control: release sticky Takeover halt after human confirmation.
    pub async fn release_takeover(&self) {
        self.takeover.release();
        let mut state = self.state.lock().await;
        state.clear_error();
        state.bump(&Node::Status);
    }

    /// Host-only control: approve one pending human Yield requirement for single-use retry.
    ///
    /// Approving a Yield never clears `context_tainted` and cannot override active secure input
    /// or active Takeover.
    pub async fn approve_yield(
        &self,
        yield_id: &str,
    ) -> Result<DesktopYieldRequirement, ErrorCode> {
        let (req, pending_list) = {
            let mut state = self.state.lock().await;
            let req = state
                .pending_yields
                .remove(yield_id)
                .ok_or(ErrorCode::NotFound)?;
            let confirm_tokens = state
                .pending_confirm_tokens
                .remove(yield_id)
                .unwrap_or_default();
            let satisfied_prior_kinds = state
                .pending_satisfied_kinds
                .remove(yield_id)
                .unwrap_or_default();
            state.approved_yields.insert(
                yield_id.to_string(),
                ApprovedYieldGrant {
                    app_key: normalize_app_key(&req.app_id),
                    action_fingerprint: req.action_fingerprint.clone(),
                    kind: req.kind,
                    confirm_tokens,
                    satisfied_prior_kinds,
                },
            );
            state.bump(&Node::Status);
            let pending = state.pending_yields.values().cloned().collect::<Vec<_>>();
            (req, pending)
        };
        self.yields_tx.send_replace(pending_list);
        Ok(req)
    }

    /// Host-only control: deny and discard one pending human Yield requirement.
    pub async fn deny_yield(&self, yield_id: &str) -> Result<DesktopYieldRequirement, ErrorCode> {
        let (req, pending_list) = {
            let mut state = self.state.lock().await;
            let req = state
                .pending_yields
                .remove(yield_id)
                .ok_or(ErrorCode::NotFound)?;
            state.pending_confirm_tokens.remove(yield_id);
            state.pending_satisfied_kinds.remove(yield_id);
            state.approved_yields.remove(yield_id);
            state.bump(&Node::Status);
            let pending = state.pending_yields.values().cloned().collect::<Vec<_>>();
            (req, pending)
        };
        self.yields_tx.send_replace(pending_list);
        Ok(req)
    }

    /// Revalidate live observation gates before serving nonzero-offset cached chunks from an
    /// already-open fid, preventing open fids from bypassing Takeover, secure input, or
    /// allowlist revocation.
    async fn revalidate_cached_read(&self, node: &Node) -> Result<(), ErrorCode> {
        match node {
            Node::Screen => {
                if self.takeover.is_active() || self.refresh_secure_input().await? {
                    return Err(ErrorCode::NoAccess);
                }
                let state = self.state.lock().await;
                if !state.allow_full_screen_capture && state.allowlist.is_empty() {
                    return Err(ErrorCode::NoAccess);
                }
                Ok(())
            }
            Node::AppSnapshot(app_id) => {
                if self.takeover.is_active() || self.refresh_secure_input().await? {
                    return Err(ErrorCode::NoAccess);
                }
                let _ = self.resolve_allowlisted_app(app_id).await?;
                Ok(())
            }
            Node::AppMeta(app_id)
            | Node::AppAct(app_id)
            | Node::AppCtl(app_id)
            | Node::AppDir(app_id) => {
                let _ = self.resolve_allowlisted_app(app_id).await?;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub(super) async fn try_activate_overlay(
        &self,
        overlay: &OverlayState,
    ) -> Result<(), DesktopBackendError> {
        if !overlay.visible {
            return Err(DesktopBackendError::new(
                ErrorCode::NoAccess,
                "visible presence overlay is disabled or suspended; desktop actuation requires an active click-through indicator",
            ));
        }
        self.platform.sync_overlay(overlay).await?;
        self.overlay_tx.send_replace(overlay.clone());
        Ok(())
    }

    pub(super) async fn publish_overlay(&self, overlay: OverlayState) {
        self.overlay_tx.send_replace(overlay.clone());
        let _ = self.platform.sync_overlay(&overlay).await;
    }

    pub(super) async fn commit_top_ctl(&self, bytes: &[u8]) -> Result<(), ErrorCode> {
        match parse_top_ctl(bytes)? {
            TopCtlCommand::Refresh => {
                let _ = self.refresh_secure_input().await?;
                let _ = self.resolve_discovered_apps().await?;
                let mut state = self.state.lock().await;
                state.bump(&Node::AppsDir);
                state.bump(&Node::WindowsDir);
                state.bump(&Node::Status);
                Ok(())
            }
            TopCtlCommand::Takeover { reason } => {
                let _ = self.trigger_takeover(reason).await;
                Ok(())
            }
            TopCtlCommand::Cancel => {
                self.takeover.cancel_in_flight();
                let _ = self.platform.cancel_pending_actuation().await;
                Ok(())
            }
            TopCtlCommand::Disallow(app_id) => {
                let _ = self.disallow_app(&app_id).await;
                Ok(())
            }
            TopCtlCommand::Taint => {
                self.set_context_tainted(true).await;
                Ok(())
            }
        }
    }

    pub(super) async fn commit_app_ctl(&self, app_id: &str, bytes: &[u8]) -> Result<(), ErrorCode> {
        match parse_app_ctl(bytes)? {
            AppCtlCommand::Refresh => {
                let _ = self.refresh_secure_input().await?;
                let _ = self.resolve_allowlisted_app(app_id).await?;
                let mut state = self.state.lock().await;
                state.bump(&Node::AppMeta(app_id.to_string()));
                state.bump(&Node::AppSnapshot(app_id.to_string()));
                Ok(())
            }
            AppCtlCommand::Focus => {
                let req = DesktopActionRequest {
                    action: "focus".to_string(),
                    target_ref: None,
                    text: None,
                    value: None,
                    args: Vec::new(),
                    steps: Vec::new(),
                    point: None,
                    window_id: None,
                    human_yield_approval_id: None,
                    human_yield_approval_ids: Vec::new(),
                    reason: Some("focus via apps/<id>/ctl".to_string()),
                };
                self.execute_app_action(app_id, req).await
            }
            AppCtlCommand::Cancel => {
                let _ = self.resolve_allowlisted_app(app_id).await?;
                self.takeover.cancel_in_flight();
                let _ = self.platform.cancel_pending_actuation().await;
                Ok(())
            }
        }
    }

    pub(super) async fn publish_pending_yields(&self) {
        let pending = self
            .state
            .lock()
            .await
            .pending_yields
            .values()
            .cloned()
            .collect();
        self.yields_tx.send_replace(pending);
    }

    pub(super) async fn refresh_secure_input(&self) -> Result<bool, ErrorCode> {
        let active = match self.platform.is_secure_input_active().await {
            Ok(active) => active,
            Err(err) => {
                // Fail closed when secure-input probe fails unexpectedly.
                self.state
                    .lock()
                    .await
                    .record_error(format!("secure-input probe failed (fail-closed): {err}"));
                true
            }
        };
        let updated_overlay = {
            let mut state = self.state.lock().await;
            state.apply_secure_input(active)
        };
        if let Some(overlay) = updated_overlay {
            self.publish_overlay(overlay).await;
        }
        if active {
            self.takeover.cancel_in_flight();
        }
        Ok(active)
    }

    async fn commit_write(&self, node: Node, bytes: Vec<u8>) -> Result<(), ErrorCode> {
        if self.state.lock().await.read_only {
            return Err(ErrorCode::NoAccess);
        }
        match node {
            Node::Ctl => self.commit_top_ctl(&bytes).await,
            Node::AppAct(app_id) => {
                let req: DesktopActionRequest =
                    serde_json::from_slice(&bytes).map_err(|_| ErrorCode::BadRequest)?;
                self.execute_app_action(&app_id, req).await
            }
            Node::AppCtl(app_id) => self.commit_app_ctl(&app_id, &bytes).await,
            _ => Err(ErrorCode::Unsupported),
        }
    }

    async fn resolve_child(&self, node: &Node, name: &str) -> Result<Node, ErrorCode> {
        match node {
            Node::Root => match name {
                "status" => Ok(Node::Status),
                "ctl" => Ok(Node::Ctl),
                "windows" => Ok(Node::WindowsDir),
                "screen" => Ok(Node::Screen),
                "apps" => Ok(Node::AppsDir),
                _ => Err(ErrorCode::NotFound),
            },
            Node::WindowsDir => {
                let win_id = name.parse::<u64>().map_err(|_| ErrorCode::NotFound)?;
                let all_windows = self.platform.list_windows().await.map_err(|e| e.code)?;
                let win = all_windows
                    .into_iter()
                    .find(|w| w.window_id == win_id && w.visible)
                    .ok_or(ErrorCode::NotFound)?;
                let allowlisted = self
                    .state
                    .lock()
                    .await
                    .allowlist
                    .allows(&win.app_id, win.bundle_id.as_deref());
                if !allowlisted {
                    return Err(ErrorCode::NoAccess);
                }
                if classify_sensitive_app(&win.app_id, win.bundle_id.as_deref(), &win.app_name)
                    .is_some_and(|m| m.kind.gates_snapshot())
                    || classify_sensitive_window(&win.title).is_some()
                {
                    return Err(ErrorCode::NoAccess);
                }
                Ok(Node::WindowInfo(win_id))
            }
            Node::AppsDir => {
                let (app, _) = self.resolve_allowlisted_app(name).await?;
                Ok(Node::AppDir(app.id))
            }
            Node::AppDir(app_id) => match name {
                "meta.json" => Ok(Node::AppMeta(app_id.clone())),
                "snapshot" => Ok(Node::AppSnapshot(app_id.clone())),
                "act" => Ok(Node::AppAct(app_id.clone())),
                "ctl" => Ok(Node::AppCtl(app_id.clone())),
                _ => Err(ErrorCode::NotFound),
            },
            _ => Err(ErrorCode::NotDirectory),
        }
    }

    async fn computed_bytes(&self, node: &Node) -> Result<Vec<u8>, ErrorCode> {
        if let Some(static_bytes) = node.static_bytes() {
            return Ok(static_bytes.to_vec());
        }
        match node {
            Node::Status => {
                let _ = self.refresh_secure_input().await;
                let _ = self.resolve_discovered_apps().await;
                let takeover = self.takeover.state();
                let snapshot = self
                    .state
                    .lock()
                    .await
                    .status_snapshot(self.platform.platform_name(), takeover);
                encode_pretty_json(&snapshot)
            }
            Node::WindowsDir => {
                let windows = self.resolve_allowlisted_windows().await?;
                Ok(join_lines(
                    windows.into_iter().map(|w| w.window_id.to_string()),
                ))
            }
            Node::WindowInfo(win_id) => {
                let windows = self.resolve_allowlisted_windows().await?;
                let win = windows
                    .into_iter()
                    .find(|w| w.window_id == *win_id)
                    .ok_or(ErrorCode::NotFound)?;
                encode_pretty_json(&win)
            }
            Node::Screen => self.read_screen_payload().await,
            Node::AppsDir => {
                let (apps, _) = self.resolve_discovered_apps().await?;
                Ok(join_lines(
                    apps.into_iter()
                        .filter(|app| app.allowlisted)
                        .map(|app| app.id),
                ))
            }
            Node::AppMeta(app_id) => {
                let (app, _) = self.resolve_allowlisted_app(app_id).await?;
                encode_pretty_json(&app)
            }
            Node::AppSnapshot(app_id) => self.read_app_snapshot(app_id).await,
            Node::AppAct(app_id) => {
                let _ = self.resolve_allowlisted_app(app_id).await?;
                let receipt = self.state.lock().await.last_receipt(app_id).cloned();
                receipt.map_or_else(|| Ok(Vec::new()), |r| encode_pretty_json(&r))
            }
            _ => Err(ErrorCode::Unsupported),
        }
    }
}

#[async_trait]
impl FileServer for DesktopFs {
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
        state.fids.insert(newfid, DesktopFid::at(node));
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
        if matches!(mode, OpenMode::Write | OpenMode::ReadWrite)
            && !node.is_writable(state.read_only)
        {
            return Err(ErrorCode::NoAccess);
        }
        let qid = state.qid(&node);
        let f = state.fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
        f.mode = Some(mode);
        Ok(qid)
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let node = {
            let state = self.state.lock().await;
            if fid != Fid::ROOT {
                let f = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?;
                if !matches!(f.mode, Some(OpenMode::Read | OpenMode::ReadWrite)) {
                    return Err(ErrorCode::NoAccess);
                }
            }
            state.node_of(fid)?
        };
        if fid == Fid::ROOT {
            let bytes = self.computed_bytes(&node).await?;
            return Ok(slice_bytes(&bytes, offset, count));
        }

        let start_takeover_gen = self.takeover.generation();
        let (need_refresh, read_revoked, start_obs_gen, start_allow_gen) = {
            let mut state = self.state.lock().await;
            let obs_gen = state.observation_gen;
            let allow_gen = state.allowlist_gen;
            let f = state.fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
            if offset == 0 {
                f.read_revoked = false;
            }
            (
                offset == 0 || f.read_snapshot.is_none(),
                f.read_revoked,
                obs_gen,
                allow_gen,
            )
        };
        if read_revoked {
            return Err(ErrorCode::NoAccess);
        }
        let revoked_during_read = |state: &FsState| -> bool {
            let live_capture_revoked = node.is_live_capture()
                && (self.takeover.is_active()
                    || self.takeover.generation() != start_takeover_gen
                    || state.observation_gen != start_obs_gen
                    || state.secure_input_active);
            let allowlist_revoked =
                node.is_allowlist_scoped() && state.allowlist_gen != start_allow_gen;
            live_capture_revoked || allowlist_revoked
        };
        if need_refresh {
            let bytes = self.computed_bytes(&node).await?;
            let mut state = self.state.lock().await;
            // Revalidate observation authority AFTER async capture completes so concurrent
            // `disallow_app`, `set_allowlist`, Takeover, or secure input during capture
            // never installs or returns captured bytes.
            if revoked_during_read(&state) {
                if let Some(f) = state.fids.get_mut(&fid) {
                    f.read_snapshot = None;
                    f.read_revoked = true;
                }
                return Err(ErrorCode::NoAccess);
            }
            if let Some(f) = state.fids.get_mut(&fid) {
                let slice = slice_bytes(&bytes, offset, count);
                f.read_snapshot = Some(bytes);
                f.read_revoked = false;
                return Ok(slice);
            }
            return Err(ErrorCode::NotFound);
        } else if let Err(code) = self.revalidate_cached_read(&node).await {
            let mut state = self.state.lock().await;
            if let Some(f) = state.fids.get_mut(&fid) {
                f.read_snapshot = None;
                f.read_revoked = true;
            }
            return Err(code);
        }
        let state = self.state.lock().await;
        if revoked_during_read(&state) {
            return Err(ErrorCode::NoAccess);
        }
        let f = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?;
        if f.read_revoked {
            return Err(ErrorCode::NoAccess);
        }
        let bytes = f.read_snapshot.as_ref().ok_or(ErrorCode::NoAccess)?;
        Ok(slice_bytes(bytes, offset, count))
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        let mut state = self.state.lock().await;
        let read_only = state.read_only;
        let node = state.node_of(fid)?;
        let f = state.fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
        if !matches!(f.mode, Some(OpenMode::Write | OpenMode::ReadWrite)) {
            return Err(ErrorCode::NoAccess);
        }
        if !node.is_writable(read_only) {
            return Err(ErrorCode::Unsupported);
        }
        f.buffer_write(offset, data, node.max_write_bytes())
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let (node, qid, read_only) = {
            let state = self.state.lock().await;
            let node = state.node_of(fid)?;
            let qid = state.qid(&node);
            (node, qid, state.read_only)
        };
        let length = if qid.kind == FileKind::Dir {
            0
        } else if matches!(node, Node::Screen | Node::AppSnapshot(_)) {
            // Avoid triggering expensive on-demand captures/snapshots during metadata stat probes.
            0
        } else {
            self.computed_bytes(&node).await?.len() as u64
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
            && matches!(f.mode, Some(OpenMode::Write | OpenMode::ReadWrite))
        {
            self.commit_write(f.node, f.write_buf).await?;
        }
        Ok(())
    }
}

/// Export `server` over arbitrary async reader/writer streams using aP wire framing.
pub async fn serve_io<R, W>(server: Arc<DesktopFs>, reader: R, writer: W) -> Result<(), WireError>
where
    R: AsyncBufRead + Send + Unpin + 'static,
    W: AsyncWrite + Unpin,
{
    let file_server: Arc<dyn FileServer> = server;
    export_file_server(file_server, reader, writer).await
}

/// Export `server` over process stdio using framed aP wire transport.
pub async fn serve_stdio(server: Arc<DesktopFs>) -> Result<(), WireError> {
    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    serve_io(server, stdin, stdout).await
}

#[cfg(test)]
mod read_revocation_tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn revoking_app_while_initial_screen_capture_is_in_flight_fails_closed() {
        let platform = Arc::new(MemoryDesktopPlatform::new());
        platform.seed_app(DesktopAppRecord {
            id: "com.apple.TextEdit".to_string(),
            bundle_id: Some("com.apple.TextEdit".to_string()),
            display_name: "TextEdit".to_string(),
            pid: Some(801),
            driver: DesktopAppDriver::Accessibility,
            nsh_protocol: None,
            allowlisted: false,
            sensitive_surface: None,
            active_window_count: 1,
        });
        platform.seed_window(DesktopWindowInfo {
            window_id: 801,
            app_id: "com.apple.TextEdit".to_string(),
            bundle_id: Some("com.apple.TextEdit".to_string()),
            app_name: "TextEdit".to_string(),
            title: "SecretDraft.txt".to_string(),
            bounds: DesktopBounds {
                x: 0,
                y: 0,
                width: 400,
                height: 300,
            },
            focused: true,
            visible: true,
            driver: DesktopAppDriver::Accessibility,
        });
        platform.set_capture_screen_delay(Some(Duration::from_millis(80)));

        let desktop = Arc::new(DesktopFs::new(
            platform.clone(),
            Arc::new(MemoryNshAgentBridge::new()),
            DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
        ));
        let fid = Fid::new(42);
        desktop
            .walk(Fid::ROOT, fid, &["screen".to_string()])
            .await
            .unwrap();
        desktop.open(fid, OpenMode::Read).await.unwrap();

        let desktop_bg = desktop.clone();
        let read_task = tokio::spawn(async move { desktop_bg.read(fid, 0, 4096).await });

        tokio::time::timeout(
            Duration::from_secs(2),
            platform.wait_for_capture_screen_start(),
        )
        .await
        .expect("screen capture entered backend wait");

        // Revoke the app while `capture_screen` is mid-flight (after pre-capture checks passed).
        assert!(desktop.disallow_app("com.apple.TextEdit").await);
        let err = read_task
            .await
            .expect("read task joined")
            .expect_err("revocation during capture must reject captured bytes");
        assert_eq!(err, ErrorCode::NoAccess);
        // Subsequent nonzero-offset read must also fail closed (no snapshot installed).
        assert_eq!(
            desktop.read(fid, 1, 64).await.unwrap_err(),
            ErrorCode::NoAccess
        );
        desktop.clunk(fid).await.unwrap();
    }

    #[tokio::test]
    async fn set_allowlist_removing_app_cancels_in_flight_actuation() {
        let platform = Arc::new(MemoryDesktopPlatform::new());
        platform.seed_app(DesktopAppRecord {
            id: "com.apple.TextEdit".to_string(),
            bundle_id: Some("com.apple.TextEdit".to_string()),
            display_name: "TextEdit".to_string(),
            pid: Some(802),
            driver: DesktopAppDriver::Accessibility,
            nsh_protocol: None,
            allowlisted: false,
            sensitive_surface: None,
            active_window_count: 1,
        });
        platform.set_action_delay(Some(Duration::from_secs(5)));

        let desktop = Arc::new(DesktopFs::new(
            platform.clone(),
            Arc::new(MemoryNshAgentBridge::new()),
            DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
        ));
        let fid = Fid::new(43);
        desktop
            .walk(
                Fid::ROOT,
                fid,
                &[
                    "apps".to_string(),
                    "com.apple.TextEdit".to_string(),
                    "act".to_string(),
                ],
            )
            .await
            .unwrap();
        desktop.open(fid, OpenMode::Write).await.unwrap();
        desktop
            .write(fid, 0, br#"{"action":"focus"}"#)
            .await
            .unwrap();

        let desktop_bg = desktop.clone();
        let act_task = tokio::spawn(async move { desktop_bg.clunk(fid).await });
        tokio::time::timeout(Duration::from_secs(2), platform.wait_for_action_start())
            .await
            .expect("actuation entered backend");

        // Replacing the allowlist without TextEdit must immediately cancel in-flight actuation.
        desktop.set_allowlist(["com.apple.Notes"]).await.unwrap();
        let err = act_task
            .await
            .expect("joined")
            .expect_err("removed app actuation must cancel");
        assert_eq!(err, ErrorCode::NoAccess);
        assert!(platform.cancel_calls() >= 1);
        assert!(platform.recorded_accessibility_actions().is_empty());
    }

    #[tokio::test]
    async fn takeover_after_nsh_ipc_dispatch_preserves_unknown_outcome() {
        let platform = Arc::new(MemoryDesktopPlatform::new());
        platform.seed_app(DesktopAppRecord {
            id: "alan-gui".to_string(),
            bundle_id: Some("alan-gui".to_string()),
            display_name: "Alan".to_string(),
            pid: Some(803),
            driver: DesktopAppDriver::NshAgent,
            nsh_protocol: Some("nsh-agent/0.3".to_string()),
            allowlisted: false,
            sensitive_surface: None,
            active_window_count: 1,
        });
        let nsh = Arc::new(MemoryNshAgentBridge::new());
        nsh.register_app("alan-gui", serde_json::json!({ "elements": [] }));
        nsh.set_action_delay(Some(Duration::from_secs(5)));

        let desktop = Arc::new(DesktopFs::new(
            platform,
            nsh.clone(),
            DesktopFsConfig::new().with_allowlisted_apps(["alan-gui"]),
        ));
        let act_fid = Fid::new(44);
        desktop
            .walk(
                Fid::ROOT,
                act_fid,
                &[
                    "apps".to_string(),
                    "alan-gui".to_string(),
                    "act".to_string(),
                ],
            )
            .await
            .unwrap();
        desktop.open(act_fid, OpenMode::Write).await.unwrap();
        desktop
            .write(act_fid, 0, br#"{"action":"press","target_ref":"btn-send"}"#)
            .await
            .unwrap();

        let desktop_bg = desktop.clone();
        let act_task = tokio::spawn(async move { desktop_bg.clunk(act_fid).await });
        tokio::time::timeout(Duration::from_secs(2), nsh.wait_for_act_start())
            .await
            .expect("nsh IPC request dispatched");

        let _ = desktop.trigger_takeover("hotkey after ipc dispatch").await;
        let err = act_task
            .await
            .expect("joined")
            .expect_err("takeover during nsh IPC must fail closed");
        assert_eq!(err, ErrorCode::NoAccess);

        // Receipt must preserve `UnknownOutcome` and guide snapshot inspection before retrying.
        let read_fid = Fid::new(45);
        desktop
            .walk(
                Fid::ROOT,
                read_fid,
                &[
                    "apps".to_string(),
                    "alan-gui".to_string(),
                    "act".to_string(),
                ],
            )
            .await
            .unwrap();
        desktop.open(read_fid, OpenMode::Read).await.unwrap();
        let raw = desktop.read(read_fid, 0, 8192).await.unwrap();
        desktop.clunk(read_fid).await.unwrap();
        let receipt: DesktopActionReceipt = serde_json::from_slice(&raw).unwrap();
        assert_eq!(receipt.outcome, DesktopActionOutcome::UnknownOutcome);
        assert!(
            receipt.message.contains("apps/alan-gui/snapshot"),
            "post-dispatch nsh Takeover must guide caller to inspect snapshot: {}",
            receipt.message
        );
    }
}
