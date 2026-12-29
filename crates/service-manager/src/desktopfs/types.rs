//! Domain value types, DTOs, overlay state, and Takeover cancellation primitives for `desktopfs`.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use alan_ap::ErrorCode;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// Maximum commit-on-clunk control command payload accepted by `ctl` (64 KiB).
pub const MAX_CTL_BYTES: usize = 64 * 1024;
/// Maximum commit-on-clunk action payload accepted by `apps/<id>/act` (256 KiB).
pub const MAX_ACT_BYTES: usize = 256 * 1024;
/// Maximum raw screenshot byte size accepted from the platform capture adapter (10 MiB).
pub const MAX_SCREEN_CAPTURE_BYTES: usize = 10 * 1024 * 1024;
/// Canonical `nsh-agent/0.3` semantic bridge protocol prefix.
pub const NSH_AGENT_PROTOCOL_PREFIX: &str = "nsh-agent/0.3";
/// Canonical title set on `Alan.app`'s click-through Companion presence overlay window.
pub const COMPANION_OVERLAY_WINDOW_TITLE: &str = "Alan Companion Presence Overlay";

/// OS identity of the active trusted click-through Companion presence overlay window.
///
/// Used to exclude ONLY the trusted click-through presence overlay from front-to-back
/// coordinate occlusion checks while preserving strict rejection of `Alan.app`'s normal
/// interactive windows and all unrelated foreground windows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedOverlayWindow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<u64>,
}

impl TrustedOverlayWindow {
    /// Whether `win` matches this trusted click-through Companion overlay window.
    pub fn matches_window_info(&self, win: &DesktopWindowInfo) -> bool {
        if let Some(wid) = self.window_id {
            return wid != 0 && win.window_id == wid;
        }
        if self.owner_pid.is_some() {
            let owned_by_alan = win
                .bundle_id
                .as_deref()
                .is_some_and(|b| b.eq_ignore_ascii_case("systems.thinksmart.alan"))
                || win.app_id.eq_ignore_ascii_case("systems.thinksmart.alan")
                || win.app_id.eq_ignore_ascii_case("alan-gui")
                || win.app_name.eq_ignore_ascii_case("Alan");
            return owned_by_alan && win.title == COMPANION_OVERLAY_WINDOW_TITLE;
        }
        false
    }
}

/// Structured backend error carrying an aP [`ErrorCode`] and diagnostic detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopBackendError {
    pub code: ErrorCode,
    pub message: String,
}

impl DesktopBackendError {
    /// Construct a new [`DesktopBackendError`].
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for DesktopBackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for DesktopBackendError {}

/// Backing driver selected for a desktop application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DesktopAppDriver {
    /// Native `nsh-agent/0.3` semantic IPC bridge (`/mnt/ui/<app>` semantics).
    #[serde(rename = "nsh-agent/0.3")]
    NshAgent,
    /// Platform OS Accessibility and visual capture fallback.
    #[serde(rename = "accessibility")]
    Accessibility,
}

/// Screen rectangle in logical desktop points.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl DesktopBounds {
    /// Whether `point` falls inside `[x, x + width) x [y, y + height)`.
    pub fn contains(&self, point: DesktopPoint) -> bool {
        if self.width == 0 || self.height == 0 {
            return false;
        }
        let px = i64::from(point.x);
        let py = i64::from(point.y);
        let left = i64::from(self.x);
        let top = i64::from(self.y);
        let right = left.saturating_add(i64::from(self.width));
        let bottom = top.saturating_add(i64::from(self.height));
        px >= left && px < right && py >= top && py < bottom
    }
}

/// 2D screen coordinate in logical desktop points.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopPoint {
    pub x: i32,
    pub y: i32,
}

/// Metadata describing one visible allowlisted window under `windows/<window_id>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopWindowInfo {
    pub window_id: u64,
    pub app_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    pub app_name: String,
    pub title: String,
    pub bounds: DesktopBounds,
    pub focused: bool,
    pub visible: bool,
    pub driver: DesktopAppDriver,
}

/// Metadata projected at `apps/<id>/meta.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopAppRecord {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub driver: DesktopAppDriver,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nsh_protocol: Option<String>,
    pub allowlisted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive_surface: Option<String>,
    pub active_window_count: usize,
}

/// Normalized UI control element inside [`DesktopSnapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopUiElement {
    pub ref_id: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub focused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<DesktopBounds>,
    #[serde(default)]
    pub actions: Vec<String>,
}

fn default_true() -> bool {
    true
}

/// Structured observation returned by `apps/<id>/snapshot`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopSnapshot {
    pub app_id: String,
    pub driver: DesktopAppDriver,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    pub captured_at: String,
    pub revision: u64,
    #[serde(default)]
    pub windows: Vec<DesktopWindowInfo>,
    #[serde(default)]
    pub elements: Vec<DesktopUiElement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nsh_snapshot: Option<serde_json::Value>,
}

/// Raw on-demand screen capture returned by a [`super::platform::DesktopPlatform`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopScreenCapture {
    pub format: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub captured_at: String,
    pub bytes: Vec<u8>,
}

/// JSON payload projected at `/mnt/desktop/screen`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopScreenPayload {
    pub format: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub captured_at: String,
    pub capture_scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_window_id: Option<u64>,
    pub data_base64: String,
    #[serde(default)]
    pub allowlisted_windows: Vec<DesktopWindowInfo>,
    pub overlay_visible: bool,
}

/// Single semantic step in an `nsh-agent/0.3` `act` request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NshActionStep {
    #[serde(rename = "ref")]
    pub target_ref: String,
    pub action: String,
    #[serde(default)]
    pub args: Vec<serde_json::Value>,
}

/// Commit-on-clunk JSON action written to `apps/<id>/act`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopActionRequest {
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    #[serde(default)]
    pub args: Vec<serde_json::Value>,
    #[serde(default)]
    pub steps: Vec<NshActionStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<DesktopPoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human_yield_approval_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub human_yield_approval_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl DesktopActionRequest {
    /// Validate action shape and reject control-character or malformed inputs.
    pub fn validate(&self) -> Result<(), ErrorCode> {
        let action = self.action.trim();
        if action.is_empty()
            || action.len() > 64
            || !action
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(ErrorCode::BadRequest);
        }
        if let Some(target) = self.target_ref.as_deref()
            && (target.trim().is_empty()
                || target.len() > 256
                || target.bytes().any(|b| matches!(b, b'\0' | b'\r' | b'\n')))
        {
            return Err(ErrorCode::BadRequest);
        }
        if let Some(text) = self.text.as_deref()
            && (text.len() > 32 * 1024 || text.contains('\0'))
        {
            return Err(ErrorCode::BadRequest);
        }
        if self.steps.len() > 32 {
            return Err(ErrorCode::BadRequest);
        }
        for step in &self.steps {
            if step.target_ref.trim().is_empty()
                || step.target_ref.len() > 256
                || step.action.trim().is_empty()
                || step.action.len() > 64
                || step
                    .target_ref
                    .bytes()
                    .any(|b| matches!(b, b'\0' | b'\r' | b'\n'))
                || step
                    .action
                    .bytes()
                    .any(|b| matches!(b, b'\0' | b'\r' | b'\n'))
            {
                return Err(ErrorCode::BadRequest);
            }
        }
        if let Some(approval) = self.human_yield_approval_id.as_deref()
            && (approval.trim().is_empty() || approval.len() > 128 || approval.contains('\0'))
        {
            return Err(ErrorCode::BadRequest);
        }
        if self.human_yield_approval_ids.len() > 8 {
            return Err(ErrorCode::BadRequest);
        }
        for approval in &self.human_yield_approval_ids {
            if approval.trim().is_empty() || approval.len() > 128 || approval.contains('\0') {
                return Err(ErrorCode::BadRequest);
            }
        }
        Ok(())
    }

    /// Collect all non-empty Yield approval IDs supplied on this request, deduplicated in order.
    pub fn approval_ids(&self) -> Vec<&str> {
        let mut out = Vec::new();
        if let Some(id) = self
            .human_yield_approval_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push(id);
        }
        for raw in &self.human_yield_approval_ids {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && !out.contains(&trimmed) {
                out.push(trimmed);
            }
        }
        out
    }

    /// Build a compact human-readable summary for Yield prompts and overlay indicators.
    pub fn summary(&self) -> String {
        if let Some(target) = self.target_ref.as_deref() {
            format!("{}({target})", self.action)
        } else if let Some(first) = self.steps.first() {
            format!("{}({} -> {})", self.action, first.target_ref, first.action)
        } else if let Some(pt) = self.point {
            format!("{}({}, {})", self.action, pt.x, pt.y)
        } else {
            self.action.clone()
        }
    }
}

/// Why a desktop operation requires explicit human Yield confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopYieldKind {
    /// Target is a sensitive system, credential, password manager, terminal, or security dialog.
    SensitiveSurface,
    /// Caller context is tainted (`context_tainted == true`) and action mutates GUI state.
    TaintedContext,
    /// `nsh-agent/0.3` bridge requires a two-phase single-use `confirmToken`.
    ConfirmTokenRequired,
}

/// Pending human Yield requirement surfaced in `/mnt/desktop/status` and action receipts.
///
/// Raw two-phase `confirmToken` values stay strictly server-side and are never serialized here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopYieldRequirement {
    pub yield_id: String,
    pub kind: DesktopYieldKind,
    pub app_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    pub reason: String,
    pub action_summary: String,
    pub action_fingerprint: String,
    #[serde(default)]
    pub confirm_token_required: bool,
    pub created_at: String,
}

/// Terminal outcome recorded for an `apps/<id>/act` invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopActionOutcome {
    Completed,
    YieldRequired,
    CancelledByTakeover,
    SuspendedSecureInput,
    Denied,
    /// Post-dispatch transport/timeout failure where the external UI action may have
    /// already taken effect; caller must inspect `apps/<id>/snapshot` before retrying.
    UnknownOutcome,
}

/// Receipt readable from `apps/<id>/act` after an attempted action.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopActionReceipt {
    pub request_id: String,
    pub app_id: String,
    pub driver: DesktopAppDriver,
    pub outcome: DesktopActionOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yield_request: Option<DesktopYieldRequirement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    pub message: String,
    pub completed_at: String,
}

/// Observable click-through presence overlay state projected in `/mnt/desktop/status`
/// and forwarded to [`super::platform::DesktopPlatform::sync_overlay`] / watch subscribers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayState {
    /// Whether the visible presence overlay is armed for active actuation.
    pub enabled: bool,
    /// Whether the click-through border/cursor indicator is currently visible on screen.
    pub visible: bool,
    /// Non-bypassable click-through invariant (`ignoresMouseEvents = true`).
    pub click_through: bool,
    /// True whenever macOS secure input forced the overlay to suspend automatically.
    pub suspended_for_secure_input: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_app_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_target: Option<DesktopPoint>,
    pub generation: u64,
}

impl Default for OverlayState {
    fn default() -> Self {
        Self {
            enabled: true,
            visible: false,
            click_through: true,
            suspended_for_secure_input: false,
            active_app_id: None,
            active_action: None,
            cursor_target: None,
            generation: 0,
        }
    }
}

/// Observable Takeover emergency-stop state projected in `/mnt/desktop/status`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverState {
    pub active: bool,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triggered_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub cancelled_actions: u64,
}

/// Authoritative OS secure-input posture (password fields, PIN prompts, hardware auth modals).
///
/// Replaces bare `bool` probes so generic Wayland compositors or unsupported platforms
/// without password-field attestation never silently impersonate `Inactive`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecureInputState {
    /// Platform or compositor positively attests no secure input is active.
    Inactive,
    /// Platform or compositor attests secure input is active (hard block).
    Active,
    /// Platform cannot observe other clients' password inputs (e.g. generic Wayland / unsupported).
    #[default]
    Unverifiable,
}

impl SecureInputState {
    /// Convert a positively attested boolean probe (e.g. macOS Carbon or `alan-comp`) into state.
    pub const fn from_attested_active(active: bool) -> Self {
        if active { Self::Active } else { Self::Inactive }
    }

    /// Canonical snake_case wire label used across `/mnt/sys/security/secure_input` and status JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inactive => "inactive",
            Self::Active => "active",
            Self::Unverifiable => "unverifiable",
        }
    }

    /// Fail-closed gate for sensitive capture and overlay suspension.
    pub const fn blocks_sensitive_capture(self, allow_unverified_session_opt_in: bool) -> bool {
        match self {
            Self::Inactive => false,
            Self::Active => true,
            Self::Unverifiable => !allow_unverified_session_opt_in,
        }
    }
}

/// Read-only status document projected at `/mnt/desktop/status`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopStatusSnapshot {
    pub mount_access: String,
    pub platform: String,
    pub allowlisted_apps: Vec<String>,
    #[serde(default)]
    pub allow_full_screen_capture: bool,
    pub context_tainted: bool,
    pub secure_input_active: bool,
    #[serde(default)]
    pub secure_input_state: SecureInputState,
    pub takeover: TakeoverState,
    pub overlay: OverlayState,
    pub pending_yields: Vec<DesktopYieldRequirement>,
    pub active_actuations: usize,
    pub nsh_bridges_discovered: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// Initial host-configured posture for [`super::DesktopFs`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopFsConfig {
    pub read_only: bool,
    pub allowlisted_apps: Vec<String>,
    pub allow_full_screen_capture: bool,
    pub context_tainted: bool,
    pub overlay_enabled: bool,
    pub allow_unverified_secure_input: bool,
}

impl Default for DesktopFsConfig {
    fn default() -> Self {
        Self {
            read_only: false,
            allowlisted_apps: Vec::new(),
            allow_full_screen_capture: false,
            context_tainted: false,
            overlay_enabled: true,
            allow_unverified_secure_input: false,
        }
    }
}

impl DesktopFsConfig {
    /// Create a fail-closed default configuration (empty allowlist, click-through overlay enabled).
    pub fn new() -> Self {
        Self::default()
    }

    /// Clamp the FileServer locally to read-only.
    pub fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    /// Seed the explicit per-app allowlist configured by the Host operator.
    pub fn with_allowlisted_apps<I, S>(mut self, apps: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.allowlisted_apps = apps.into_iter().map(Into::into).collect();
        self
    }

    /// Explicitly opt into whole-screen capture for `/mnt/desktop/screen` instead of
    /// allowlisted-window-only capture (defaults to `false`, fail-closed).
    pub fn with_allow_full_screen_capture(mut self, allow: bool) -> Self {
        self.allow_full_screen_capture = allow;
        self
    }

    /// Set the initial `context_tainted` posture.
    pub fn with_context_tainted(mut self, tainted: bool) -> Self {
        self.context_tainted = tainted;
        self
    }
}

/// Snapshot carried over the Takeover/cancellation watch channel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CancelSnapshot {
    pub takeover_active: bool,
    pub cancel_gen: u64,
}

struct TakeoverInner {
    active: AtomicBool,
    generation: AtomicU64,
    cancelled_actions: AtomicU64,
    metadata: Mutex<Option<(String, String)>>,
    tx: watch::Sender<CancelSnapshot>,
}

/// Lightweight, thread-safe Takeover controller that immediately cancels all in-flight
/// GUI actuations without acquiring the async FileServer state lock.
///
/// Designed to be invoked synchronously from global hotkey callbacks (such as `Alan.app`
/// in Phase C3) as well as from `/mnt/desktop/ctl` `takeover`.
#[derive(Clone)]
pub struct TakeoverController {
    inner: Arc<TakeoverInner>,
}

impl Default for TakeoverController {
    fn default() -> Self {
        Self::new()
    }
}

impl TakeoverController {
    /// Construct a fresh inactive [`TakeoverController`].
    pub fn new() -> Self {
        let (tx, _rx) = watch::channel(CancelSnapshot::default());
        Self {
            inner: Arc::new(TakeoverInner {
                active: AtomicBool::new(false),
                generation: AtomicU64::new(0),
                cancelled_actions: AtomicU64::new(0),
                metadata: Mutex::new(None),
                tx,
            }),
        }
    }

    /// Immediately engage Takeover halt and wake every in-flight [`DesktopCancelSignal`].
    pub fn trigger(&self, reason: impl Into<String>) -> u64 {
        let reason = reason.into();
        let triggered_at = Utc::now().to_rfc3339();
        self.inner.active.store(true, Ordering::SeqCst);
        let generation = self.inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut meta) = self.inner.metadata.lock() {
            *meta = Some((triggered_at, reason));
        }
        self.inner.tx.send_replace(CancelSnapshot {
            takeover_active: true,
            cancel_gen: generation,
        });
        generation
    }

    /// Cancel currently in-flight actuations without engaging sticky Takeover.
    pub fn cancel_in_flight(&self) -> u64 {
        let active = self.inner.active.load(Ordering::SeqCst);
        let generation = self.inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.inner.tx.send_replace(CancelSnapshot {
            takeover_active: active,
            cancel_gen: generation,
        });
        generation
    }

    /// Release sticky Takeover (Host operator action only; never callable from untrusted `ctl`).
    pub fn release(&self) {
        self.inner.active.store(false, Ordering::SeqCst);
        let generation = self.inner.generation.load(Ordering::SeqCst);
        if let Ok(mut meta) = self.inner.metadata.lock() {
            *meta = None;
        }
        self.inner.tx.send_replace(CancelSnapshot {
            takeover_active: false,
            cancel_gen: generation,
        });
    }

    /// Whether Takeover halt is currently active.
    pub fn is_active(&self) -> bool {
        self.inner.active.load(Ordering::SeqCst)
    }

    /// Current monotonic cancellation generation.
    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::SeqCst)
    }

    /// Record that an in-flight actuation was halted by Takeover.
    pub fn record_cancelled_action(&self) {
        self.inner.cancelled_actions.fetch_add(1, Ordering::SeqCst);
    }

    /// Produce an observable [`TakeoverState`] snapshot.
    pub fn state(&self) -> TakeoverState {
        let active = self.inner.active.load(Ordering::SeqCst);
        let generation = self.inner.generation.load(Ordering::SeqCst);
        let cancelled_actions = self.inner.cancelled_actions.load(Ordering::SeqCst);
        let (triggered_at, reason) = self
            .inner
            .metadata
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
            .map_or((None, None), |(ts, r)| (Some(ts), Some(r)));
        TakeoverState {
            active,
            generation,
            triggered_at,
            reason,
            cancelled_actions,
        }
    }

    /// Acquire a [`DesktopCancelSignal`] for a newly started actuation, failing closed if
    /// Takeover is already active.
    pub fn begin_signal(&self) -> Result<DesktopCancelSignal, ErrorCode> {
        let rx = self.inner.tx.subscribe();
        let current = *rx.borrow();
        if current.takeover_active || self.is_active() {
            return Err(ErrorCode::NoAccess);
        }
        Ok(DesktopCancelSignal {
            rx: Some(rx),
            start_gen: current.cancel_gen,
        })
    }
}

/// Per-actuation cancellation signal tied to a [`TakeoverController`] generation.
#[derive(Clone)]
pub struct DesktopCancelSignal {
    rx: Option<watch::Receiver<CancelSnapshot>>,
    start_gen: u64,
}

impl DesktopCancelSignal {
    /// Construct a detached signal that never fires (for non-actuation probes).
    pub fn never() -> Self {
        Self {
            rx: None,
            start_gen: 0,
        }
    }

    /// Whether Takeover or cancellation has already fired since this actuation began.
    pub fn is_cancelled(&self) -> bool {
        let Some(rx) = self.rx.as_ref() else {
            return false;
        };
        let snap = *rx.borrow();
        snap.takeover_active || snap.cancel_gen != self.start_gen
    }

    /// Resolves immediately as soon as Takeover or explicit cancellation fires.
    pub async fn cancelled(&mut self) {
        let Some(rx) = self.rx.as_mut() else {
            std::future::pending::<()>().await;
            return;
        };
        let start_gen = self.start_gen;
        let _ = rx
            .wait_for(|snap| snap.takeover_active || snap.cancel_gen != start_gen)
            .await;
    }
}
