//! Platform adapter trait for OS Accessibility, screen capture, secure-input detection,
//! visible click-through overlay hooks, and immediate actuation cancellation.

#[cfg(any(test, feature = "test-utils"))]
use std::collections::BTreeMap;
use std::sync::Arc;
#[cfg(any(test, feature = "test-utils"))]
use std::sync::Mutex;
#[cfg(any(test, feature = "test-utils"))]
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
#[cfg(any(test, feature = "test-utils"))]
use std::time::Duration;

use alan_ap::ErrorCode;
use async_trait::async_trait;
#[cfg(any(test, feature = "test-utils"))]
use chrono::Utc;
use serde_json::Value;
#[cfg(any(test, feature = "test-utils"))]
use serde_json::json;

#[cfg(any(test, feature = "test-utils"))]
use super::policy::normalize_app_key;
use super::types::{
    DesktopActionRequest, DesktopAppRecord, DesktopBackendError, DesktopCancelSignal,
    DesktopScreenCapture, DesktopSnapshot, DesktopWindowInfo, OverlayState, SecureInputState,
};
#[cfg(any(test, feature = "test-utils"))]
use super::types::{DesktopAppDriver, DesktopUiElement};

/// Pluggable OS desktop backend isolated behind a clean async trait so Linux CI
/// compiles and tests cleanly without macOS frameworks.
#[async_trait]
pub trait DesktopPlatform: Send + Sync {
    /// Human-readable platform adapter identifier (for example `"macos"`, `"memory"`, `"unsupported"`).
    fn platform_name(&self) -> &'static str;

    /// Enumerate running desktop applications visible to the host adapter.
    async fn list_apps(&self) -> Result<Vec<DesktopAppRecord>, DesktopBackendError>;

    /// Enumerate visible desktop windows in front-to-back z-order (topmost first, matching
    /// macOS `CGWindowListCopyWindowInfo`).
    async fn list_windows(&self) -> Result<Vec<DesktopWindowInfo>, DesktopBackendError>;

    /// Whether whole-screen capture (`capture_screen(None)`) is supported by this platform.
    ///
    /// Platforms that only expose compositor-redacted per-window snapshots (such as AlanOS
    /// `/mnt/sys/win/windows/<id>/snapshot.png`) return `false` so `DesktopFs` routes authorized
    /// screen reads to an inspected window and reports `capture_scope = "window"` truthfully.
    fn supports_full_screen_capture(&self) -> bool {
        true
    }

    /// Capture an on-demand screenshot (honoring OS Screen Recording permissions).
    ///
    /// When `window_id` is `Some(id)`, implementations MUST capture only that authorized
    /// window's pixels rather than the full desktop. `None` requests a full-screen capture
    /// and is only invoked when the Host explicitly opted into whole-screen observation.
    async fn capture_screen(
        &self,
        window_id: Option<u64>,
    ) -> Result<DesktopScreenCapture, DesktopBackendError>;

    /// Capture a structured Accessibility tree snapshot for `app`.
    async fn accessibility_snapshot(
        &self,
        app: &DesktopAppRecord,
    ) -> Result<DesktopSnapshot, DesktopBackendError>;

    /// Execute an Accessibility GUI action on `app`, halting immediately when `cancel` fires.
    async fn accessibility_act(
        &self,
        app: &DesktopAppRecord,
        request: &DesktopActionRequest,
        cancel: DesktopCancelSignal,
    ) -> Result<Value, DesktopBackendError>;

    /// Report authoritative OS secure-input posture (password field / Touch ID / secure keyboard entry).
    async fn secure_input_state(&self) -> Result<SecureInputState, DesktopBackendError>;

    /// Optional lock-free in-process secure-input check used for cached nonzero-offset reads.
    /// Returns `None` when checking secure input requires spawning an external probe subprocess.
    fn fast_secure_input_state(&self) -> Option<SecureInputState> {
        None
    }

    /// Synchronize click-through visible presence overlay state with the platform host.
    async fn sync_overlay(&self, state: &OverlayState) -> Result<(), DesktopBackendError>;

    /// Abort any pending OS-level input events immediately upon Takeover.
    async fn cancel_pending_actuation(&self) -> Result<(), DesktopBackendError>;
}

/// Cross-platform fallback when native OS desktop Accessibility / ScreenCapture is unavailable.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnavailableDesktopPlatform;

#[async_trait]
impl DesktopPlatform for UnavailableDesktopPlatform {
    fn platform_name(&self) -> &'static str {
        "unsupported"
    }

    async fn list_apps(&self) -> Result<Vec<DesktopAppRecord>, DesktopBackendError> {
        Ok(Vec::new())
    }

    async fn list_windows(&self) -> Result<Vec<DesktopWindowInfo>, DesktopBackendError> {
        Ok(Vec::new())
    }

    async fn capture_screen(
        &self,
        _window_id: Option<u64>,
    ) -> Result<DesktopScreenCapture, DesktopBackendError> {
        Err(DesktopBackendError::new(
            ErrorCode::Unsupported,
            "native screen capture is unavailable on this platform",
        ))
    }

    async fn accessibility_snapshot(
        &self,
        app: &DesktopAppRecord,
    ) -> Result<DesktopSnapshot, DesktopBackendError> {
        Err(DesktopBackendError::new(
            ErrorCode::Unsupported,
            format!(
                "native Accessibility snapshot for `{}` is unavailable on this platform",
                app.id
            ),
        ))
    }

    async fn accessibility_act(
        &self,
        app: &DesktopAppRecord,
        _request: &DesktopActionRequest,
        _cancel: DesktopCancelSignal,
    ) -> Result<Value, DesktopBackendError> {
        Err(DesktopBackendError::new(
            ErrorCode::Unsupported,
            format!(
                "native Accessibility actuation for `{}` is unavailable on this platform",
                app.id
            ),
        ))
    }

    async fn secure_input_state(&self) -> Result<SecureInputState, DesktopBackendError> {
        Ok(SecureInputState::Unverifiable)
    }

    fn fast_secure_input_state(&self) -> Option<SecureInputState> {
        Some(SecureInputState::Unverifiable)
    }

    async fn sync_overlay(&self, state: &OverlayState) -> Result<(), DesktopBackendError> {
        if state.visible {
            return Err(DesktopBackendError::new(
                ErrorCode::Unsupported,
                "visible presence overlay renderer is unavailable on this platform",
            ));
        }
        Ok(())
    }

    async fn cancel_pending_actuation(&self) -> Result<(), DesktopBackendError> {
        Ok(())
    }
}

/// Construct the default OS [`DesktopPlatform`] adapter for the current compilation target.
pub fn default_platform() -> Arc<dyn DesktopPlatform> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(super::platform_macos::MacOsDesktopPlatform::new())
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(platform) = super::platform_linux::LinuxSysFsDesktopPlatform::try_default() {
            return Arc::new(platform);
        }
        Arc::new(UnavailableDesktopPlatform)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Arc::new(UnavailableDesktopPlatform)
    }
}

/// Recorded Accessibility action observed by [`MemoryDesktopPlatform`].
#[cfg(any(test, feature = "test-utils"))]
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedAccessibilityAction {
    pub app_id: String,
    pub request: DesktopActionRequest,
}

#[cfg(any(test, feature = "test-utils"))]
#[derive(Default)]
struct MemoryPlatformState {
    apps: BTreeMap<String, DesktopAppRecord>,
    windows: Vec<DesktopWindowInfo>,
    list_windows_error: Option<DesktopBackendError>,
    snapshots: BTreeMap<String, Vec<DesktopUiElement>>,
    screen_capture: Option<DesktopScreenCapture>,
    window_captures: BTreeMap<u64, DesktopScreenCapture>,
    captured_window_ids: Vec<Option<u64>>,
    overlay_history: Vec<OverlayState>,
    accessibility_actions: Vec<RecordedAccessibilityAction>,
    accessibility_snapshot_calls: usize,
    list_apps_calls: usize,
    list_windows_calls: usize,
    secure_input_calls: usize,
    action_delay: Option<Duration>,
    secure_input_probe_delay: Option<Duration>,
    capture_screen_delay: Option<Duration>,
}

/// Deterministic in-memory [`DesktopPlatform`] for cross-platform automated tests.
#[cfg(any(test, feature = "test-utils"))]
#[derive(Clone)]
pub struct MemoryDesktopPlatform {
    state: Arc<Mutex<MemoryPlatformState>>,
    secure_input_state: Arc<AtomicU8>,
    cancel_calls: Arc<AtomicUsize>,
    in_flight_started: Arc<tokio::sync::Notify>,
    secure_input_probe_started: Arc<tokio::sync::Notify>,
    capture_screen_started: Arc<tokio::sync::Notify>,
}

#[cfg(any(test, feature = "test-utils"))]
impl Default for MemoryDesktopPlatform {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(test, feature = "test-utils"))]
impl MemoryDesktopPlatform {
    /// Construct an empty deterministic [`MemoryDesktopPlatform`] with a minimal PNG fixture.
    pub fn new() -> Self {
        let initial = MemoryPlatformState {
            screen_capture: Some(DesktopScreenCapture {
                format: "png".to_string(),
                mime_type: "image/png".to_string(),
                width: 1280,
                height: 800,
                captured_at: "2026-12-23T00:00:00Z".to_string(),
                bytes: vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0],
            }),
            ..Default::default()
        };
        Self {
            state: Arc::new(Mutex::new(initial)),
            secure_input_state: Arc::new(AtomicU8::new(0)),
            cancel_calls: Arc::new(AtomicUsize::new(0)),
            in_flight_started: Arc::new(tokio::sync::Notify::new()),
            secure_input_probe_started: Arc::new(tokio::sync::Notify::new()),
            capture_screen_started: Arc::new(tokio::sync::Notify::new()),
        }
    }

    /// Seed a desktop application record.
    pub fn seed_app(&self, app: DesktopAppRecord) {
        if let Ok(mut guard) = self.state.lock() {
            guard.apps.insert(normalize_app_key(&app.id), app);
        }
    }

    /// Seed a visible window behind previously seeded windows (front-to-back z-order).
    pub fn seed_window(&self, window: DesktopWindowInfo) {
        if let Ok(mut guard) = self.state.lock() {
            guard.windows.push(window);
        }
    }

    /// Seed a visible window in front of all previously seeded windows (topmost in z-order).
    pub fn seed_window_front(&self, window: DesktopWindowInfo) {
        if let Ok(mut guard) = self.state.lock() {
            guard.windows.insert(0, window);
        }
    }

    /// Seed Accessibility UI elements returned for `app_id`.
    pub fn seed_accessibility_elements(&self, app_id: &str, elements: Vec<DesktopUiElement>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.snapshots.insert(normalize_app_key(app_id), elements);
        }
    }

    /// Inject a simulated `list_windows()` error to verify fail-closed behavior.
    pub fn set_list_windows_error(&self, err: Option<DesktopBackendError>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.list_windows_error = err;
        }
    }

    /// Seed a window-scoped screenshot capture returned when `capture_screen(Some(window_id))` runs.
    pub fn seed_window_capture(&self, window_id: u64, capture: DesktopScreenCapture) {
        if let Ok(mut guard) = self.state.lock() {
            guard.window_captures.insert(window_id, capture);
        }
    }

    /// Recorded `window_id` arguments passed to [`DesktopPlatform::capture_screen`].
    pub fn recorded_screen_captures(&self) -> Vec<Option<u64>> {
        self.state
            .lock()
            .map(|g| g.captured_window_ids.clone())
            .unwrap_or_default()
    }

    /// Toggle simulated OS secure-input state (`Active` vs `Inactive`).
    pub fn set_secure_input_active(&self, active: bool) {
        self.secure_input_state
            .store(u8::from(active), Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn set_secure_input_state(&self, state: SecureInputState) {
        let encoded = match state {
            SecureInputState::Inactive => 0,
            SecureInputState::Active => 1,
            SecureInputState::Unverifiable => 2,
        };
        self.secure_input_state.store(encoded, Ordering::SeqCst);
    }

    fn load_secure_input_state(&self) -> SecureInputState {
        match self.secure_input_state.load(Ordering::SeqCst) {
            0 => SecureInputState::Inactive,
            1 => SecureInputState::Active,
            _ => SecureInputState::Unverifiable,
        }
    }

    /// Set an artificial delay on `accessibility_act` to test mid-flight Takeover cancellation.
    pub fn set_action_delay(&self, delay: Option<Duration>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.action_delay = delay;
        }
    }

    /// Set an artificial delay on `is_secure_input_active` to test concurrent revocation races.
    pub fn set_secure_input_probe_delay(&self, delay: Option<Duration>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.secure_input_probe_delay = delay;
        }
    }

    /// Wait until an in-flight `accessibility_act` call has entered execution.
    pub async fn wait_for_action_start(&self) {
        self.in_flight_started.notified().await;
    }

    /// Wait until `is_secure_input_active` has entered its probe wait.
    pub async fn wait_for_secure_input_probe_start(&self) {
        self.secure_input_probe_started.notified().await;
    }

    /// Set an artificial delay inside `capture_screen` to test in-flight observation revocation.
    pub fn set_capture_screen_delay(&self, delay: Option<Duration>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.capture_screen_delay = delay;
        }
    }

    /// Wait until an in-flight `capture_screen` call has entered its backend wait.
    pub async fn wait_for_capture_screen_start(&self) {
        self.capture_screen_started.notified().await;
    }

    /// Number of `list_apps` calls observed by this mock platform.
    pub fn list_apps_calls(&self) -> usize {
        self.state.lock().map(|g| g.list_apps_calls).unwrap_or(0)
    }

    /// Number of `list_windows` calls observed by this mock platform.
    pub fn list_windows_calls(&self) -> usize {
        self.state.lock().map(|g| g.list_windows_calls).unwrap_or(0)
    }

    /// Number of `is_secure_input_active` calls observed by this mock platform.
    pub fn secure_input_calls(&self) -> usize {
        self.state.lock().map(|g| g.secure_input_calls).unwrap_or(0)
    }

    /// Recorded Accessibility actions that completed without cancellation.
    pub fn recorded_accessibility_actions(&self) -> Vec<RecordedAccessibilityAction> {
        self.state
            .lock()
            .map(|g| g.accessibility_actions.clone())
            .unwrap_or_default()
    }

    /// Number of Accessibility snapshot calls invoked on this platform adapter.
    pub fn accessibility_snapshot_calls(&self) -> usize {
        self.state
            .lock()
            .map(|g| g.accessibility_snapshot_calls)
            .unwrap_or(0)
    }

    /// Recorded click-through overlay state updates.
    pub fn overlay_history(&self) -> Vec<OverlayState> {
        self.state
            .lock()
            .map(|g| g.overlay_history.clone())
            .unwrap_or_default()
    }

    /// Number of times [`DesktopPlatform::cancel_pending_actuation`] was called.
    pub fn cancel_calls(&self) -> usize {
        self.cancel_calls.load(Ordering::SeqCst)
    }
}

#[cfg(any(test, feature = "test-utils"))]
#[async_trait]
impl DesktopPlatform for MemoryDesktopPlatform {
    fn platform_name(&self) -> &'static str {
        "memory"
    }

    async fn list_apps(&self) -> Result<Vec<DesktopAppRecord>, DesktopBackendError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| DesktopBackendError::new(ErrorCode::Io, "memory platform poisoned"))?;
        guard.list_apps_calls = guard.list_apps_calls.saturating_add(1);
        Ok(guard.apps.values().cloned().collect())
    }

    async fn list_windows(&self) -> Result<Vec<DesktopWindowInfo>, DesktopBackendError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| DesktopBackendError::new(ErrorCode::Io, "memory platform poisoned"))?;
        guard.list_windows_calls = guard.list_windows_calls.saturating_add(1);
        if let Some(err) = guard.list_windows_error.clone() {
            return Err(err);
        }
        Ok(guard.windows.clone())
    }

    async fn capture_screen(
        &self,
        window_id: Option<u64>,
    ) -> Result<DesktopScreenCapture, DesktopBackendError> {
        let delay = self.state.lock().ok().and_then(|g| g.capture_screen_delay);
        if let Some(delay) = delay {
            self.capture_screen_started.notify_waiters();
            tokio::time::sleep(delay).await;
        }
        let mut guard = self
            .state
            .lock()
            .map_err(|_| DesktopBackendError::new(ErrorCode::Io, "memory platform poisoned"))?;
        guard.captured_window_ids.push(window_id);
        if let Some(wid) = window_id
            && let Some(capture) = guard.window_captures.get(&wid)
        {
            return Ok(capture.clone());
        }
        guard.screen_capture.clone().ok_or_else(|| {
            DesktopBackendError::new(ErrorCode::Unsupported, "no mock screen capture configured")
        })
    }

    async fn accessibility_snapshot(
        &self,
        app: &DesktopAppRecord,
    ) -> Result<DesktopSnapshot, DesktopBackendError> {
        let key = normalize_app_key(&app.id);
        let mut guard = self
            .state
            .lock()
            .map_err(|_| DesktopBackendError::new(ErrorCode::Io, "memory platform poisoned"))?;
        guard.accessibility_snapshot_calls = guard.accessibility_snapshot_calls.saturating_add(1);
        let elements = guard.snapshots.get(&key).cloned().unwrap_or_default();
        let windows: Vec<DesktopWindowInfo> = guard
            .windows
            .iter()
            .filter(|w| normalize_app_key(&w.app_id) == key)
            .cloned()
            .collect();
        Ok(DesktopSnapshot {
            app_id: app.id.clone(),
            driver: DesktopAppDriver::Accessibility,
            protocol: None,
            captured_at: Utc::now().to_rfc3339(),
            revision: guard.accessibility_snapshot_calls as u64,
            windows,
            elements,
            nsh_snapshot: None,
        })
    }

    async fn accessibility_act(
        &self,
        app: &DesktopAppRecord,
        request: &DesktopActionRequest,
        mut cancel: DesktopCancelSignal,
    ) -> Result<Value, DesktopBackendError> {
        if cancel.is_cancelled() {
            return Err(DesktopBackendError::new(
                ErrorCode::NoAccess,
                "actuation cancelled before execution by Takeover",
            ));
        }
        let delay = self.state.lock().ok().and_then(|g| g.action_delay);
        self.in_flight_started.notify_waiters();
        if let Some(delay) = delay {
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    return Err(DesktopBackendError::new(
                        ErrorCode::NoAccess,
                        "actuation interrupted immediately by Takeover",
                    ));
                }
                () = tokio::time::sleep(delay) => {}
            }
        }
        if cancel.is_cancelled() {
            return Err(DesktopBackendError::new(
                ErrorCode::NoAccess,
                "actuation cancelled by Takeover",
            ));
        }
        let mut guard = self
            .state
            .lock()
            .map_err(|_| DesktopBackendError::new(ErrorCode::Io, "memory platform poisoned"))?;
        guard
            .accessibility_actions
            .push(RecordedAccessibilityAction {
                app_id: app.id.clone(),
                request: request.clone(),
            });
        Ok(json!({
            "ok": true,
            "driver": "accessibility",
            "app_id": app.id,
            "action": request.action,
        }))
    }

    async fn secure_input_state(&self) -> Result<SecureInputState, DesktopBackendError> {
        let delay = self.state.lock().ok().and_then(|mut g| {
            g.secure_input_calls = g.secure_input_calls.saturating_add(1);
            g.secure_input_probe_delay
        });
        if let Some(delay) = delay {
            self.secure_input_probe_started.notify_waiters();
            tokio::time::sleep(delay).await;
        }
        Ok(self.load_secure_input_state())
    }

    fn fast_secure_input_state(&self) -> Option<SecureInputState> {
        Some(self.load_secure_input_state())
    }

    async fn sync_overlay(&self, state: &OverlayState) -> Result<(), DesktopBackendError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| DesktopBackendError::new(ErrorCode::Io, "memory platform poisoned"))?;
        guard.overlay_history.push(state.clone());
        Ok(())
    }

    async fn cancel_pending_actuation(&self) -> Result<(), DesktopBackendError> {
        self.cancel_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}
