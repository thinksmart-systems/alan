//! Client-side bounded Owner Companion `/mnt/term` `FileServer` (`CompanionTermFs`) and
//! shared export stream handle (`CompanionExportHandle`).
//!
//! Reuses [`crate::desktopfs::DesktopFs`] directly for `/mnt/term/screen` and Tier 2
//! `/mnt/term/ui/<app>/{meta.json,snapshot,act,ctl}` while structurally omitting raw
//! primary-Mac shell, ambient `$HOME`, and primary-Mac credentials.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat, VersionTable};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use tokio::sync::{Mutex, watch};
use tokio::time::Instant;

use crate::desktopfs::{
    DesktopFs, DesktopFsConfig, DesktopPlatform, NshAgentBridge, OverlayState, normalize_app_key,
    valid_app_id,
};

use super::types::{
    CompanionRevocationReason, CompanionSelectionSnapshot, CompanionTccPermissions,
    CompanionTermConfig, CompanionTermStatus, CompanionTier, is_prohibited_companion_app,
    validate_idle_timeout,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum TermNode {
    Root,
    Status,
    Selection,
    Screen,
    UiDir,
    UiAppDir(String),
    UiAppLeaf(String, String),
}

impl TermNode {
    fn is_dir(&self) -> bool {
        matches!(self, Self::Root | Self::UiDir | Self::UiAppDir(_))
    }

    fn is_writable(&self) -> bool {
        matches!(self, Self::UiAppLeaf(_, leaf) if matches!(leaf.as_str(), "act" | "ctl"))
    }
}

struct TermFid {
    node: TermNode,
    mode: Option<OpenMode>,
    backing_desktop_fid: Option<Fid>,
    read_snapshot: Option<Vec<u8>>,
}

struct TermFidState {
    versions: VersionTable,
    fids: HashMap<Fid, TermFid>,
}

impl TermFidState {
    fn new() -> Self {
        Self {
            versions: VersionTable::new(),
            fids: HashMap::new(),
        }
    }

    fn qid(&self, node: &TermNode) -> Qid {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        node.hash(&mut hasher);
        let path = hasher.finish();
        Qid {
            kind: if node.is_dir() {
                FileKind::Dir
            } else {
                FileKind::File
            },
            version: self.versions.get(path),
            path,
        }
    }
}

struct ActivityWindow {
    deadline: Instant,
    expires_at_utc: DateTime<Utc>,
}

/// Bounded client-side Owner Companion `FileServer` exported over a reverse `aP` channel
/// (local Unix socket or ADR-0072 Iroh QUIC) to mount at `/mnt/term` in `Personal` Root.
pub struct CompanionTermFs {
    tier: CompanionTier,
    idle_timeout: Duration,
    tcc: CompanionTccPermissions,
    desktop: Arc<DesktopFs>,
    selection: RwLock<CompanionSelectionSnapshot>,
    activity: RwLock<ActivityWindow>,
    deadline_tx: watch::Sender<Instant>,
    revoked: AtomicBool,
    revocation_reason: RwLock<Option<CompanionRevocationReason>>,
    revoked_tx: watch::Sender<Option<CompanionRevocationReason>>,
    state: Mutex<TermFidState>,
}

impl CompanionTermFs {
    /// Construct a bounded [`CompanionTermFs`] backed by `desktop` and `config`.
    ///
    /// Fails closed with [`ErrorCode::NoAccess`] if Tier 2 is requested without required
    /// macOS Screen Recording and Accessibility TCC permissions, or [`ErrorCode::BadRequest`]
    /// if `idle_timeout` is outside allowed bounds.
    pub fn new(desktop: Arc<DesktopFs>, config: CompanionTermConfig) -> Result<Self, ErrorCode> {
        let idle_timeout = validate_idle_timeout(config.idle_timeout)?;
        if config.tier == CompanionTier::Tier2Interactive
            && (!config.tcc.accessibility || !config.tcc.screen_recording)
        {
            return Err(ErrorCode::NoAccess);
        }
        let now_instant = Instant::now();
        let now_utc = Utc::now();
        let deadline = now_instant + idle_timeout;
        let expires_at_utc = now_utc + chrono::Duration::from_std(idle_timeout).unwrap_or_default();
        let (deadline_tx, _deadline_rx) = watch::channel(deadline);
        let (revoked_tx, _revoked_rx) = watch::channel(None);
        let selection = config
            .initial_selection
            .unwrap_or_else(|| CompanionSelectionSnapshot::new(None, None, None, None));
        Ok(Self {
            tier: config.tier,
            idle_timeout,
            tcc: config.tcc,
            desktop,
            selection: RwLock::new(selection),
            activity: RwLock::new(ActivityWindow {
                deadline,
                expires_at_utc,
            }),
            deadline_tx,
            revoked: AtomicBool::new(false),
            revocation_reason: RwLock::new(None),
            revoked_tx,
            state: Mutex::new(TermFidState::new()),
        })
    }

    /// Construct a [`CompanionTermFs`] together with a properly configured backing [`DesktopFs`]
    /// (with full-screen capture enabled for Tier 1 `/mnt/term/screen` and click-through overlay
    /// enabled for Tier 2).
    pub fn from_platform(
        platform: Arc<dyn DesktopPlatform>,
        nsh_bridge: Arc<dyn NshAgentBridge>,
        allowlisted_apps: impl IntoIterator<Item = String>,
        config: CompanionTermConfig,
    ) -> Result<Self, ErrorCode> {
        let mut desktop_cfg =
            DesktopFsConfig::new().with_allow_full_screen_capture(config.tcc.screen_recording);
        desktop_cfg.overlay_enabled = true;
        if config.tier == CompanionTier::Tier2Interactive {
            let mut filtered = Vec::new();
            for app in allowlisted_apps {
                if !valid_app_id(&app) {
                    return Err(ErrorCode::BadRequest);
                }
                if is_prohibited_companion_app(&app, None, &app).is_some() {
                    return Err(ErrorCode::NoAccess);
                }
                filtered.push(app);
            }
            desktop_cfg = desktop_cfg.with_allowlisted_apps(filtered);
        }
        let desktop = Arc::new(DesktopFs::new(platform, nsh_bridge, desktop_cfg));
        Self::new(desktop, config)
    }

    /// Configured activation tier (`Tier1ReadOnly` or `Tier2Interactive`).
    pub const fn tier(&self) -> CompanionTier {
        self.tier
    }

    /// Configured idle-timeout duration (default 15 minutes).
    pub const fn idle_timeout(&self) -> Duration {
        self.idle_timeout
    }

    /// Underlying [`DesktopFs`] driving `/mnt/term/screen` and Tier 2 `/mnt/term/ui/<app>`.
    pub fn desktop(&self) -> &Arc<DesktopFs> {
        &self.desktop
    }

    /// Update the primary-Mac clipboard / active selection snapshot served at `/mnt/term/selection`.
    pub fn set_selection(&self, snapshot: CompanionSelectionSnapshot) {
        *self
            .selection
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = snapshot;
    }

    /// Explicitly add an allowlisted app for Tier 2 `/mnt/term/ui/<app>`.
    ///
    /// Rejects Tier 1 calls and structurally rejects primary-Mac terminals, shells, Keychain,
    /// password managers, and System Settings (checking both identifier strings and resolved
    /// `DesktopAppRecord` bundle ID / display name metadata) with [`ErrorCode::NoAccess`].
    pub async fn allow_app(&self, app_id: &str) -> Result<String, ErrorCode> {
        if self.tier != CompanionTier::Tier2Interactive {
            return Err(ErrorCode::NoAccess);
        }
        if !valid_app_id(app_id) {
            return Err(ErrorCode::BadRequest);
        }
        self.ensure_app_not_prohibited(app_id).await?;
        self.desktop.allow_app(app_id).await
    }

    async fn ensure_app_not_prohibited(&self, app_id: &str) -> Result<(), ErrorCode> {
        if is_prohibited_companion_app(app_id, None, app_id).is_some() {
            return Err(ErrorCode::NoAccess);
        }
        let target_key = normalize_app_key(app_id);
        let apps = self.desktop.discovered_apps().await?;
        for app in apps {
            let matches_id = normalize_app_key(&app.id) == target_key;
            let matches_bundle = app
                .bundle_id
                .as_deref()
                .is_some_and(|bundle| normalize_app_key(bundle) == target_key);
            if (matches_id || matches_bundle)
                && is_prohibited_companion_app(&app.id, app.bundle_id.as_deref(), &app.display_name)
                    .is_some()
            {
                return Err(ErrorCode::NoAccess);
            }
        }
        Ok(())
    }

    /// Remove an app from the Tier 2 allowlist and cancel any in-flight actuation.
    pub async fn disallow_app(&self, app_id: &str) -> bool {
        self.desktop.disallow_app(app_id).await
    }

    /// Record local human presence activity to refresh the idle-timeout deadline (no-op once
    /// revoked or expired).
    pub fn touch_activity(&self) -> bool {
        if self.is_revoked_or_expired() {
            return false;
        }
        let now_instant = Instant::now();
        let now_utc = Utc::now();
        let next_deadline = now_instant + self.idle_timeout;
        let next_utc = now_utc + chrono::Duration::from_std(self.idle_timeout).unwrap_or_default();
        {
            let mut guard = self
                .activity
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if Instant::now() >= guard.deadline || self.revoked.load(Ordering::Acquire) {
                return false;
            }
            guard.deadline = next_deadline;
            guard.expires_at_utc = next_utc;
        }
        let _ = self.deadline_tx.send_replace(next_deadline);
        true
    }

    /// Immediately revoke this companion projection, halt any in-flight `DesktopFs` actuation,
    /// hide the visible presence overlay, and wake export stream teardown.
    pub async fn revoke(&self, reason: CompanionRevocationReason) {
        let already = self.revoked.swap(true, Ordering::AcqRel);
        if !already {
            *self
                .revocation_reason
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(reason.clone());
            let _ = self.revoked_tx.send_replace(Some(reason.clone()));
        }
        let _ = self
            .desktop
            .trigger_takeover(format!("companion revoked: {reason}"))
            .await;
    }

    /// Convenience trigger for user toggling companion mode off.
    pub async fn toggle_off(&self) {
        self.revoke(CompanionRevocationReason::ClientToggleOff)
            .await;
    }

    /// Convenience trigger for macOS screen lock / sleep notification.
    pub async fn on_screen_lock(&self) {
        self.revoke(CompanionRevocationReason::ScreenLocked).await;
    }

    /// Convenience trigger for the global Takeover hotkey.
    pub async fn on_takeover(&self) {
        self.revoke(CompanionRevocationReason::Takeover).await;
    }

    /// Whether revocation or idle expiry has occurred.
    pub fn is_revoked_or_expired(&self) -> bool {
        if self.revoked.load(Ordering::Acquire) {
            return true;
        }
        let deadline = self
            .activity
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .deadline;
        Instant::now() >= deadline
    }

    /// Wait until explicit revocation, screen lock, Takeover, or idle timeout expires.
    pub async fn wait_until_revoked_or_idle_expired(&self) -> CompanionRevocationReason {
        let mut revoked_rx = self.revoked_tx.subscribe();
        let mut deadline_rx = self.deadline_tx.subscribe();
        loop {
            if let Some(reason) = revoked_rx.borrow().clone() {
                return reason;
            }
            let current_deadline = *deadline_rx.borrow();
            if Instant::now() >= current_deadline {
                self.revoke(CompanionRevocationReason::IdleTimeout).await;
                return CompanionRevocationReason::IdleTimeout;
            }
            tokio::select! {
                biased;
                changed = revoked_rx.changed() => {
                    if changed.is_err() {
                        return CompanionRevocationReason::TransportDisconnected;
                    }
                    if let Some(reason) = revoked_rx.borrow().clone() {
                        return reason;
                    }
                }
                changed = deadline_rx.changed() => {
                    if changed.is_err() {
                        return CompanionRevocationReason::TransportDisconnected;
                    }
                }
                () = tokio::time::sleep_until(current_deadline) => {
                    let latest_deadline = *deadline_rx.borrow();
                    if Instant::now() >= latest_deadline {
                        self.revoke(CompanionRevocationReason::IdleTimeout).await;
                        return CompanionRevocationReason::IdleTimeout;
                    }
                }
            }
        }
    }

    fn ensure_active(&self) -> Result<(), ErrorCode> {
        if self.revoked.load(Ordering::Acquire) {
            return Err(ErrorCode::NoAccess);
        }
        if self.desktop.takeover_controller().is_active() {
            return Err(ErrorCode::NoAccess);
        }
        let deadline = self
            .activity
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .deadline;
        if Instant::now() >= deadline {
            if !self.revoked.swap(true, Ordering::AcqRel) {
                *self
                    .revocation_reason
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                    Some(CompanionRevocationReason::IdleTimeout);
                let _ = self
                    .revoked_tx
                    .send_replace(Some(CompanionRevocationReason::IdleTimeout));
            }
            return Err(ErrorCode::NoAccess);
        }
        Ok(())
    }

    async fn render_status_bytes(&self) -> Result<Vec<u8>, ErrorCode> {
        let secure_input = self
            .desktop
            .check_secure_input_active()
            .await
            .unwrap_or(true);
        let takeover_active = self.desktop.takeover_controller().is_active();
        let revoked = self.is_revoked_or_expired();
        let active = !revoked && !takeover_active;
        let desktop_overlay = self.desktop.subscribe_overlay().borrow().clone();
        let overlay = OverlayState {
            enabled: self.tier == CompanionTier::Tier2Interactive && desktop_overlay.enabled,
            visible: self.tier == CompanionTier::Tier2Interactive
                && active
                && !secure_input
                && desktop_overlay.enabled,
            click_through: true,
            suspended_for_secure_input: secure_input || desktop_overlay.suspended_for_secure_input,
            active_app_id: desktop_overlay.active_app_id,
            active_action: desktop_overlay.active_action,
            cursor_target: desktop_overlay.cursor_target,
            generation: desktop_overlay.generation,
        };
        let allowlisted_apps = if self.tier == CompanionTier::Tier2Interactive && active {
            self.list_allowed_ui_apps().await.unwrap_or_default()
        } else {
            Vec::new()
        };
        let expires_at_utc = self
            .activity
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .expires_at_utc;
        let revocation_reason = self
            .revocation_reason
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(ToString::to_string);
        let status = CompanionTermStatus {
            active,
            tier: self.tier,
            lease_expires_at: expires_at_utc.to_rfc3339(),
            idle_timeout_secs: self.idle_timeout.as_secs(),
            idle_timeout_ms: u64::try_from(self.idle_timeout.as_millis()).unwrap_or(u64::MAX),
            overlay,
            allowlisted_apps,
            tcc: self.tcc,
            takeover_active,
            revoked,
            revocation_reason,
        };
        let mut bytes = serde_json::to_vec_pretty(&status).map_err(|_| ErrorCode::Io)?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    async fn list_allowed_ui_apps(&self) -> Result<Vec<String>, ErrorCode> {
        let apps = self.desktop.discovered_apps().await?;
        Ok(apps
            .into_iter()
            .filter(|app| {
                app.allowlisted
                    && valid_app_id(&app.id)
                    && is_prohibited_companion_app(
                        &app.id,
                        app.bundle_id.as_deref(),
                        &app.display_name,
                    )
                    .is_none()
            })
            .map(|app| app.id)
            .collect())
    }

    fn resolve_step(&self, current: &TermNode, segment: &str) -> Result<TermNode, ErrorCode> {
        match current {
            TermNode::Root => match segment {
                "status" => Ok(TermNode::Status),
                "selection" => Ok(TermNode::Selection),
                "screen" => Ok(TermNode::Screen),
                "ui" => {
                    if self.tier == CompanionTier::Tier2Interactive {
                        Ok(TermNode::UiDir)
                    } else {
                        Err(ErrorCode::NotFound)
                    }
                }
                _ => Err(ErrorCode::NoAccess),
            },
            TermNode::UiDir => {
                if self.tier != CompanionTier::Tier2Interactive {
                    return Err(ErrorCode::NotFound);
                }
                if !valid_app_id(segment) {
                    return Err(ErrorCode::NotFound);
                }
                if is_prohibited_companion_app(segment, None, segment).is_some() {
                    return Err(ErrorCode::NoAccess);
                }
                Ok(TermNode::UiAppDir(segment.to_string()))
            }
            TermNode::UiAppDir(app_id) => match segment {
                "meta.json" | "snapshot" | "act" | "ctl" => {
                    Ok(TermNode::UiAppLeaf(app_id.clone(), segment.to_string()))
                }
                _ => Err(ErrorCode::NotFound),
            },
            _ => Err(ErrorCode::NotDirectory),
        }
    }

    async fn render_node_bytes(&self, node: &TermNode) -> Result<Vec<u8>, ErrorCode> {
        match node {
            TermNode::Root => {
                let listing = match self.tier {
                    CompanionTier::Tier1ReadOnly => b"status\nselection\nscreen".as_slice(),
                    CompanionTier::Tier2Interactive => b"status\nselection\nscreen\nui".as_slice(),
                };
                Ok(listing.to_vec())
            }
            TermNode::Status => self.render_status_bytes().await,
            TermNode::Selection => {
                self.ensure_active()?;
                if self.desktop.check_secure_input_active().await? {
                    return Err(ErrorCode::NoAccess);
                }
                let snapshot = self
                    .selection
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                let mut bytes = serde_json::to_vec_pretty(&snapshot).map_err(|_| ErrorCode::Io)?;
                bytes.push(b'\n');
                Ok(bytes)
            }
            TermNode::UiDir => {
                self.ensure_active()?;
                let apps = self.list_allowed_ui_apps().await?;
                Ok(apps.join("\n").into_bytes())
            }
            TermNode::UiAppDir(_) => Ok(b"meta.json\nsnapshot\nact\nctl".to_vec()),
            TermNode::Screen | TermNode::UiAppLeaf(_, _) => Err(ErrorCode::Unsupported),
        }
    }
}

#[async_trait]
impl FileServer for CompanionTermFs {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        self.ensure_active()?;
        let mut node = {
            let state = self.state.lock().await;
            if newfid == Fid::ROOT || state.fids.contains_key(&newfid) {
                return Err(ErrorCode::BadRequest);
            }
            if fid == Fid::ROOT {
                TermNode::Root
            } else {
                state
                    .fids
                    .get(&fid)
                    .map(|entry| entry.node.clone())
                    .ok_or(ErrorCode::NotFound)?
            }
        };
        for name in names {
            node = self.resolve_step(&node, name)?;
        }

        let backing_desktop_fid = match &node {
            TermNode::Screen => {
                if !self.tcc.screen_recording {
                    return Err(ErrorCode::NoAccess);
                }
                let dfid = Fid::fresh();
                self.desktop
                    .walk(Fid::ROOT, dfid, &["screen".to_string()])
                    .await?;
                Some(dfid)
            }
            TermNode::UiAppDir(app_id) => {
                self.ensure_app_not_prohibited(app_id).await?;
                let dfid = Fid::fresh();
                self.desktop
                    .walk(Fid::ROOT, dfid, &["apps".to_string(), app_id.clone()])
                    .await?;
                Some(dfid)
            }
            TermNode::UiAppLeaf(app_id, leaf) => {
                self.ensure_app_not_prohibited(app_id).await?;
                let dfid = Fid::fresh();
                self.desktop
                    .walk(
                        Fid::ROOT,
                        dfid,
                        &["apps".to_string(), app_id.clone(), leaf.clone()],
                    )
                    .await?;
                Some(dfid)
            }
            _ => None,
        };

        if let Err(code) = self.ensure_active() {
            if let Some(dfid) = backing_desktop_fid {
                let _ = self.desktop.clunk(dfid).await;
            }
            return Err(code);
        }

        let mut state = self.state.lock().await;
        if state.fids.contains_key(&newfid) {
            drop(state);
            if let Some(dfid) = backing_desktop_fid {
                let _ = self.desktop.clunk(dfid).await;
            }
            return Err(ErrorCode::BadRequest);
        }
        let qid = state.qid(&node);
        state.fids.insert(
            newfid,
            TermFid {
                node,
                mode: None,
                backing_desktop_fid,
                read_snapshot: None,
            },
        );
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        self.ensure_active()?;
        if fid == Fid::ROOT {
            if !matches!(mode, OpenMode::Read) {
                return Err(ErrorCode::NoAccess);
            }
            return Ok(self.state.lock().await.qid(&TermNode::Root));
        }

        let (node, backing_fid, qid) = {
            let state = self.state.lock().await;
            let entry = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            if entry.mode.is_some() {
                return Err(ErrorCode::BadRequest);
            }
            if matches!(
                mode,
                OpenMode::Write | OpenMode::WriteExclusive | OpenMode::ReadWrite
            ) && !entry.node.is_writable()
            {
                return Err(ErrorCode::NoAccess);
            }
            (
                entry.node.clone(),
                entry.backing_desktop_fid,
                state.qid(&entry.node),
            )
        };

        let result_qid = if let (TermNode::Screen | TermNode::UiAppLeaf(_, _), Some(dfid)) =
            (&node, backing_fid)
        {
            if matches!(node, TermNode::Screen) && !self.tcc.screen_recording {
                return Err(ErrorCode::NoAccess);
            }
            self.desktop.open(dfid, mode).await?
        } else {
            qid
        };
        self.ensure_active()?;
        let mut state = self.state.lock().await;
        let entry = state.fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
        if entry.mode.is_some() {
            return Err(ErrorCode::BadRequest);
        }
        entry.mode = Some(mode);
        Ok(result_qid)
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        self.ensure_active()?;
        if fid == Fid::ROOT {
            let bytes = self.render_node_bytes(&TermNode::Root).await?;
            return Ok(slice_bytes(&bytes, offset, count));
        }

        let (node, backing_fid, cached) = {
            let state = self.state.lock().await;
            let entry = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            if !matches!(entry.mode, Some(OpenMode::Read | OpenMode::ReadWrite)) {
                return Err(ErrorCode::NoAccess);
            }
            (
                entry.node.clone(),
                entry.backing_desktop_fid,
                if offset > 0 {
                    entry.read_snapshot.clone()
                } else {
                    None
                },
            )
        };

        if let (TermNode::Screen | TermNode::UiAppLeaf(_, _), Some(dfid)) = (&node, backing_fid) {
            if matches!(node, TermNode::Screen) && !self.tcc.screen_recording {
                return Err(ErrorCode::NoAccess);
            }
            let data = self.desktop.read(dfid, offset, count).await?;
            self.ensure_active()?;
            return Ok(data);
        }

        if let Some(bytes) = cached {
            self.ensure_active()?;
            if matches!(node, TermNode::Selection)
                && self.desktop.check_secure_input_active().await?
            {
                return Err(ErrorCode::NoAccess);
            }
            return Ok(slice_bytes(&bytes, offset, count));
        }

        let bytes = self.render_node_bytes(&node).await?;
        self.ensure_active()?;
        let slice = slice_bytes(&bytes, offset, count);
        let mut state = self.state.lock().await;
        if let Some(entry) = state.fids.get_mut(&fid) {
            entry.read_snapshot = Some(bytes);
        }
        Ok(slice)
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        self.ensure_active()?;
        let (node, backing_fid) = {
            let state = self.state.lock().await;
            let entry = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            if !matches!(
                entry.mode,
                Some(OpenMode::Write | OpenMode::WriteExclusive | OpenMode::ReadWrite)
            ) {
                return Err(ErrorCode::NoAccess);
            }
            if !entry.node.is_writable() {
                return Err(ErrorCode::NoAccess);
            }
            (entry.node.clone(), entry.backing_desktop_fid)
        };
        if let (TermNode::UiAppLeaf(_, _), Some(dfid)) = (node, backing_fid) {
            let written = self.desktop.write(dfid, offset, data).await?;
            self.ensure_active()?;
            return Ok(written);
        }
        Err(ErrorCode::NoAccess)
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        self.ensure_active()?;
        if fid == Fid::ROOT {
            let qid = self.state.lock().await.qid(&TermNode::Root);
            return Ok(Stat {
                name: String::new(),
                qid,
                length: 0,
                executable: false,
                writable: false,
            });
        }
        let (node, backing_fid, qid) = {
            let state = self.state.lock().await;
            let entry = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            (
                entry.node.clone(),
                entry.backing_desktop_fid,
                state.qid(&entry.node),
            )
        };
        if let (TermNode::Screen | TermNode::UiAppLeaf(_, _), Some(dfid)) = (&node, backing_fid) {
            let mut st = self.desktop.stat(dfid).await?;
            self.ensure_active()?;
            st.writable &= node.is_writable();
            return Ok(st);
        }
        let length = if node.is_dir() || matches!(node, TermNode::Screen) {
            0
        } else {
            self.render_node_bytes(&node).await?.len() as u64
        };
        Ok(Stat {
            name: String::new(),
            qid,
            length,
            executable: false,
            writable: node.is_writable(),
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
        let entry = self
            .state
            .lock()
            .await
            .fids
            .remove(&fid)
            .ok_or(ErrorCode::NotFound)?;
        let active = self.ensure_active().is_ok();
        if let Some(dfid) = entry.backing_desktop_fid {
            if !active {
                if !matches!(
                    entry.mode,
                    Some(OpenMode::Write | OpenMode::WriteExclusive | OpenMode::ReadWrite)
                ) {
                    let _ = self.desktop.clunk(dfid).await;
                }
                // Never commit a buffered GUI actuation after revocation or idle expiry.
                return Err(ErrorCode::NoAccess);
            }
            return self.desktop.clunk(dfid).await;
        }
        if !active {
            return Err(ErrorCode::NoAccess);
        }
        Ok(())
    }
}

fn slice_bytes(bytes: &[u8], offset: Offset, count: u32) -> Vec<u8> {
    let start = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(bytes.len());
    let end = start.saturating_add(count as usize).min(bytes.len());
    bytes[start..end].to_vec()
}
