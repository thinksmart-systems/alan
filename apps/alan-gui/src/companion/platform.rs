//! Cross-platform abstraction isolating macOS TCC pre-flight, secure-input detection,
//! hardware HID idle polling, screen lock / sleep notifications, and the click-through
//! translucent presence overlay window (`ignoresMouseEvents = true`).
//!
//! All macOS AppKit / CoreGraphics / Carbon / ApplicationServices FFI is confined strictly
//! to `platform_macos.rs` (`#[cfg(target_os = "macos")]`) so Linux builds and headless tests
//! stay 100% green without AppKit.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[cfg(target_os = "macos")]
#[path = "platform_macos.rs"]
mod macos;

#[cfg(any(target_os = "linux", test))]
#[path = "platform_linux/mod.rs"]
pub(crate) mod platform_linux;

/// Pre-flight OS permission posture for one macOS TCC capability.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TccPermissionState {
    Granted,
    Denied,
    #[default]
    Unavailable,
}

impl TccPermissionState {
    pub fn is_granted(self) -> bool {
        self == Self::Granted
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Granted => "Granted",
            Self::Denied => "Not granted",
            Self::Unavailable => "Unavailable on this OS",
        }
    }

    pub fn wire(self) -> &'static str {
        match self {
            Self::Granted => "granted",
            Self::Denied => "denied",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Underlying OS permission and attestation model backing Companion mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionPlatformKind {
    MacOsTcc,
    LinuxSysFs {
        compositor_attested: bool,
        native_overlay: bool,
        virtual_seat: bool,
    },
    LinuxDirectWayland {
        logind_lock_guard: bool,
        data_control: bool,
        layer_shell_overlay: bool,
        portal_screencast: bool,
    },
    #[default]
    Unsupported,
}

/// Pre-flight OS Screen Recording, Accessibility, and Linux capability status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompanionTccStatus {
    pub screen_recording: TccPermissionState,
    pub accessibility: TccPermissionState,
    pub platform_supported: bool,
    pub platform: CompanionPlatformKind,
}

impl CompanionTccStatus {
    pub fn macos(screen_recording: bool, accessibility: bool) -> Self {
        Self {
            screen_recording: if screen_recording {
                TccPermissionState::Granted
            } else {
                TccPermissionState::Denied
            },
            accessibility: if accessibility {
                TccPermissionState::Granted
            } else {
                TccPermissionState::Denied
            },
            platform_supported: true,
            platform: CompanionPlatformKind::MacOsTcc,
        }
    }

    pub fn unavailable() -> Self {
        Self {
            screen_recording: TccPermissionState::Unavailable,
            accessibility: TccPermissionState::Unavailable,
            platform_supported: false,
            platform: CompanionPlatformKind::Unsupported,
        }
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn linux_sysfs(
        compositor_attested: bool,
        native_overlay: bool,
        virtual_seat: bool,
    ) -> Self {
        Self {
            screen_recording: if compositor_attested {
                TccPermissionState::Granted
            } else {
                TccPermissionState::Unavailable
            },
            accessibility: if virtual_seat {
                TccPermissionState::Granted
            } else {
                TccPermissionState::Unavailable
            },
            platform_supported: true,
            platform: CompanionPlatformKind::LinuxSysFs {
                compositor_attested,
                native_overlay,
                virtual_seat,
            },
        }
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn linux_direct_wayland(
        logind_lock_guard: bool,
        data_control: bool,
        layer_shell_overlay: bool,
        portal_screencast: bool,
    ) -> Self {
        Self {
            screen_recording: if portal_screencast {
                TccPermissionState::Granted
            } else {
                TccPermissionState::Unavailable
            },
            accessibility: TccPermissionState::Unavailable,
            platform_supported: logind_lock_guard || data_control || layer_shell_overlay,
            platform: CompanionPlatformKind::LinuxDirectWayland {
                logind_lock_guard,
                data_control,
                layer_shell_overlay,
                portal_screencast,
            },
        }
    }

    pub fn is_macos(&self) -> bool {
        matches!(self.platform, CompanionPlatformKind::MacOsTcc)
    }

    /// Whether this platform session has a real visible click-through presence overlay renderer.
    pub fn has_native_overlay(&self) -> bool {
        match self.platform {
            CompanionPlatformKind::MacOsTcc => true,
            CompanionPlatformKind::LinuxSysFs { native_overlay, .. } => native_overlay,
            CompanionPlatformKind::LinuxDirectWayland {
                layer_shell_overlay,
                ..
            } => layer_shell_overlay,
            CompanionPlatformKind::Unsupported => false,
        }
    }

    pub fn can_activate_tier2(&self) -> bool {
        match self.platform {
            CompanionPlatformKind::MacOsTcc => {
                self.screen_recording.is_granted() && self.accessibility.is_granted()
            }
            CompanionPlatformKind::LinuxSysFs { native_overlay, .. } => native_overlay,
            CompanionPlatformKind::LinuxDirectWayland {
                layer_shell_overlay,
                ..
            } => layer_shell_overlay,
            CompanionPlatformKind::Unsupported => false,
        }
    }
}

/// Canonical window title set on `Alan.app`'s click-through Companion presence overlay window
/// (must stay in sync with `desktopfs::COMPANION_OVERLAY_WINDOW_TITLE`).
pub const COMPANION_OVERLAY_WINDOW_TITLE: &str = "Alan Companion Presence Overlay";

/// macOS System Settings Privacy pane for user-triggered TCC troubleshooting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TccPaneKind {
    ScreenRecording,
    Accessibility,
}

/// OS lock / sleep notification that mandates immediate hard `/mnt/term` revocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemRevocationEvent {
    ScreenLocked,
    SystemWillSleep,
    DisplayAsleep,
    SessionResigned,
    MonitorLost,
}

impl SystemRevocationEvent {
    pub fn detail(self) -> &'static str {
        match self {
            Self::ScreenLocked => "screen locked",
            Self::SystemWillSleep => "system entering sleep",
            Self::DisplayAsleep => "display went to sleep",
            Self::SessionResigned => "user session resigned",
            Self::MonitorLost => "lock/sleep revocation monitor disconnected",
        }
    }
}

/// Authoritative OS secure-input posture (password fields, PIN prompts, hardware auth modals).
///
/// Replaces bare `bool` probes so generic Wayland compositors without password-field attestation
/// never silently impersonate `Inactive`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecureInputState {
    /// Platform or compositor positively attests no secure input is active.
    Inactive,
    /// Platform or compositor attests secure input is active (hard block).
    Active,
    /// Platform cannot observe other clients' password inputs (e.g. generic Wayland).
    #[default]
    Unverifiable,
}

impl SecureInputState {
    pub const fn from_attested_active(active: bool) -> Self {
        if active { Self::Active } else { Self::Inactive }
    }

    /// Fail-closed gate for clipboard/screen export and presence overlay suspension.
    pub const fn blocks_sensitive_capture(self, allow_unverified_session_opt_in: bool) -> bool {
        match self {
            Self::Inactive => false,
            Self::Active => true,
            Self::Unverifiable => !allow_unverified_session_opt_in,
        }
    }
}

/// Provenance of an OS human-presence HID idle reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HidIdleSource {
    /// Authentic physical hardware HID (macOS `kCGEventSourceStateHIDSystemState` / `alan-comp`).
    PhysicalHid,
    /// Wayland `ext-idle-notify-v1` (may not distinguish physical vs synthetic events).
    WaylandExtIdle,
    /// `systemd-logind` `IdleSinceHint` fallback.
    LogindHint,
}

/// Elapsed human-presence idle duration paired with its provenance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HidIdleSample {
    pub idle_secs: f64,
    pub source: HidIdleSource,
}

/// Lightweight running-application summary returned by the platform adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatformAppSummary {
    pub id: String,
    pub bundle_id: Option<String>,
    pub display_name: String,
    pub pid: Option<u32>,
}

/// Primary-Mac clipboard / active selection snapshot projected at `/mnt/term/selection`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectionPayload {
    pub clipboard_text: Option<String>,
    pub active_selection: Option<String>,
    pub source_app: Option<String>,
    pub source_window_title: Option<String>,
}

/// Render specification synchronized into the click-through translucent presence overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayRenderSpec {
    pub visible: bool,
    pub click_through: bool,
    pub suspended_for_secure_input: bool,
    pub tier_label: String,
    pub active_app_id: Option<String>,
    pub active_action: Option<String>,
    pub cursor_target: Option<(i32, i32)>,
    pub takeover_hint: String,
}

impl Default for OverlayRenderSpec {
    fn default() -> Self {
        Self {
            visible: false,
            click_through: true,
            suspended_for_secure_input: false,
            tier_label: "Off".to_string(),
            active_app_id: None,
            active_action: None,
            cursor_target: None,
            takeover_hint: String::new(),
        }
    }
}

/// Display geometry in AppKit global screen coordinates (`origin = (x, y)` bottom-left, `size = (w, h)`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenFrame {
    pub origin_x: f64,
    pub origin_y: f64,
    pub width: f64,
    pub height: f64,
}

impl ScreenFrame {
    pub fn contains_appkit_point(self, x: f64, y: f64) -> bool {
        x >= self.origin_x
            && x < self.origin_x + self.width
            && y >= self.origin_y
            && y < self.origin_y + self.height
    }
}

/// Convert a global CoreGraphics top-left display point `(cx, cy)` into AppKit global
/// bottom-left screen coordinates using `primary_screen_height` (`screens[0].frame.size.height`).
pub fn cg_point_to_appkit_screen(cg_point: (i32, i32), primary_screen_height: f64) -> (f64, f64) {
    (
        f64::from(cg_point.0),
        primary_screen_height - f64::from(cg_point.1),
    )
}

/// Convert a global CoreGraphics top-left point `(cx, cy)` into local view coordinates inside
/// a full-screen overlay window positioned at `target_screen` (`window.frame == target_screen`).
pub fn cg_point_to_overlay_view_point(
    cg_point: (i32, i32),
    primary_screen_height: f64,
    target_screen: ScreenFrame,
) -> (f64, f64) {
    let (screen_x, screen_y) = cg_point_to_appkit_screen(cg_point, primary_screen_height);
    (
        screen_x - target_screen.origin_x,
        screen_y - target_screen.origin_y,
    )
}

/// Choose the target overlay screen index across single- and multi-monitor macOS layouts:
/// 1. The screen containing `cursor_target` (when active actuation reports a CG target point),
/// 2. `main_screen_idx` (when `Alan.app` holds the key window),
/// 3. `0` (primary display `NSScreen::screens()[0]`) so the overlay still renders while
///    `Alan.app` is unfocused / backgrounded during Tier 2 actuation.
pub fn select_overlay_screen_index(
    screens: &[ScreenFrame],
    cursor_target: Option<(i32, i32)>,
    main_screen_idx: Option<usize>,
) -> Option<usize> {
    let primary = screens.first()?;
    if let Some(cg_pt) = cursor_target {
        let (ax, ay) = cg_point_to_appkit_screen(cg_pt, primary.height);
        if let Some(idx) = screens.iter().position(|s| s.contains_appkit_point(ax, ay)) {
            return Some(idx);
        }
    }
    if let Some(idx) = main_screen_idx
        && idx < screens.len()
    {
        return Some(idx);
    }
    Some(0)
}

/// Read-only pre-flight probe of OS Companion permissions & capabilities.
///
/// Queries macOS TCC on macOS, delegates to [`platform_linux::select_driver`] on Linux,
/// and reports `Unavailable` on unsupported platforms or headless unit tests.
pub fn probe_tcc_status() -> CompanionTccStatus {
    #[cfg(target_os = "macos")]
    {
        if cfg!(test) {
            return CompanionTccStatus::macos(false, false);
        }
        macos::probe_tcc_status()
    }
    #[cfg(target_os = "linux")]
    {
        if cfg!(test) {
            return CompanionTccStatus::unavailable();
        }
        platform_linux::select_driver().probe_capabilities()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        CompanionTccStatus::unavailable()
    }
}

/// Probe Companion capabilities, running apps, and secure-input posture together.
pub(crate) fn probe_environment() -> (
    CompanionTccStatus,
    Vec<PlatformAppSummary>,
    SecureInputState,
) {
    (
        probe_tcc_status(),
        list_running_apps(),
        secure_input_state(),
    )
}

/// Open the relevant macOS Privacy & Security System Settings pane on explicit user click.
pub fn open_tcc_settings(kind: TccPaneKind) {
    if cfg!(test) || nsh_ui_sdk::is_agent_action_in_progress() {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        macos::open_tcc_settings(kind);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = kind;
    }
}

/// Report authoritative OS secure keyboard input posture.
///
/// On platforms without password-field attestation (such as generic Linux/Wayland prior to
/// `alan-comp`), returns [`SecureInputState::Unverifiable`] fail-closed rather than `Inactive`.
pub fn secure_input_state() -> SecureInputState {
    if cfg!(test) {
        return SecureInputState::Inactive;
    }
    #[cfg(target_os = "macos")]
    {
        SecureInputState::from_attested_active(macos::is_secure_input_active())
    }
    #[cfg(target_os = "linux")]
    {
        platform_linux::select_driver().secure_input_state()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        SecureInputState::Unverifiable
    }
}

/// Return elapsed seconds since the last real hardware HID input event paired with provenance.
/// Returns `None` when unsupported or during headless tests.
pub fn hid_idle_sample() -> Option<HidIdleSample> {
    if cfg!(test) {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        macos::hardware_hid_idle_secs().map(|idle_secs| HidIdleSample {
            idle_secs,
            source: HidIdleSource::PhysicalHid,
        })
    }
    #[cfg(target_os = "linux")]
    {
        platform_linux::select_driver().hid_idle_sample()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// Enumerate visible regular desktop applications for the Tier 2 allowlist picker.
pub fn list_running_apps() -> Vec<PlatformAppSummary> {
    if cfg!(test) {
        return Vec::new();
    }
    #[cfg(target_os = "macos")]
    {
        macos::list_running_apps()
    }
    #[cfg(target_os = "linux")]
    {
        platform_linux::select_driver().list_running_apps()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Vec::new()
    }
}

/// Decide whether `NSPasteboard` text must be fetched given the cached and current `changeCount`.
/// Returns `true` and updates `last_change_count` only when the pasteboard actually changed.
pub fn should_read_pasteboard(last_change_count: &mut Option<isize>, current: isize) -> bool {
    if *last_change_count == Some(current) {
        return false;
    }
    *last_change_count = Some(current);
    true
}

/// Read the current clipboard / frontmost-app selection for Tier 1 `/mnt/term/selection`.
/// Always returns `None` while OS secure input is active or when the pasteboard `changeCount`
/// has not advanced since the last read.
pub fn read_selection_snapshot(
    secure_input_active: bool,
    last_change_count: &mut Option<isize>,
) -> Option<SelectionPayload> {
    if secure_input_active || cfg!(test) {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        macos::read_selection_snapshot(last_change_count)
    }
    #[cfg(target_os = "linux")]
    {
        platform_linux::select_driver()
            .read_selection_snapshot(secure_input_active, last_change_count)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = last_change_count;
        None
    }
}

/// Owned subscription guard for OS screen-lock and sleep revocation notifications.
/// Unregisters observers unconditionally on drop.
pub struct SystemRevocationGuard {
    #[cfg(not(target_os = "linux"))]
    armed: bool,
    #[cfg(target_os = "macos")]
    _inner: Option<macos::MacOsLockMonitor>,
    #[cfg(target_os = "linux")]
    linux: Option<platform_linux::LinuxRevocationGuard>,
}

impl SystemRevocationGuard {
    pub fn inactive() -> Self {
        Self {
            #[cfg(not(target_os = "linux"))]
            armed: false,
            #[cfg(target_os = "macos")]
            _inner: None,
            #[cfg(target_os = "linux")]
            linux: None,
        }
    }

    pub fn is_armed(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.linux.as_ref().is_some_and(|g| g.is_armed())
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.armed
        }
    }
}

/// Install the OS screen-lock & sleep revocation monitor.
pub fn install_system_revocation_monitor(
    on_event: Arc<dyn Fn(SystemRevocationEvent) + Send + Sync>,
) -> SystemRevocationGuard {
    if cfg!(test) {
        return SystemRevocationGuard::inactive();
    }
    #[cfg(target_os = "macos")]
    {
        match macos::MacOsLockMonitor::install(on_event) {
            Some(monitor) => SystemRevocationGuard {
                armed: true,
                _inner: Some(monitor),
            },
            None => SystemRevocationGuard::inactive(),
        }
    }
    #[cfg(target_os = "linux")]
    {
        match platform_linux::select_driver().install_revocation_monitor(on_event) {
            Some(guard) => SystemRevocationGuard { linux: Some(guard) },
            None => SystemRevocationGuard::inactive(),
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = on_event;
        SystemRevocationGuard::inactive()
    }
}

/// Callback invoked once the native click-through overlay confirms whether it is visible.
pub type OverlayAckCallback = Box<dyn FnOnce(bool, Option<u64>) + Send>;

/// Owned controller for the click-through translucent presence overlay window.
/// Enforces `click_through = true` and hides/closes unconditionally on revocation or `Drop`.
pub struct PresenceOverlayController {
    last_spec: OverlayRenderSpec,
    #[cfg(target_os = "macos")]
    native: Option<macos::MacOsPresenceOverlay>,
    #[cfg(target_os = "linux")]
    linux: Option<Box<dyn platform_linux::LinuxCompanionOverlay>>,
}

impl Default for PresenceOverlayController {
    fn default() -> Self {
        Self::new()
    }
}

impl PresenceOverlayController {
    pub fn new() -> Self {
        Self {
            last_spec: OverlayRenderSpec::default(),
            #[cfg(target_os = "macos")]
            native: if cfg!(test) {
                None
            } else {
                Some(macos::MacOsPresenceOverlay::new())
            },
            #[cfg(target_os = "linux")]
            linux: if cfg!(test) {
                None
            } else {
                platform_linux::select_driver().create_overlay_controller()
            },
        }
    }

    /// Register a callback invoked whenever the native overlay window's OS window ID
    /// (`kCGWindowNumber`) becomes visible or is hidden/closed (`None`).
    pub fn set_window_id_listener(&mut self, listener: Arc<dyn Fn(Option<u64>) + Send + Sync>) {
        #[cfg(target_os = "macos")]
        if let Some(native) = self.native.as_mut() {
            native.set_window_id_listener(listener);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = listener;
        }
    }

    /// Synchronize the click-through overlay with `spec`. Suspends automatically when
    /// `spec.suspended_for_secure_input` is true or `!spec.visible`.
    pub fn sync(&mut self, spec: &OverlayRenderSpec) {
        self.sync_with_ack(spec, None);
    }

    /// Synchronize the click-through overlay with `spec` and invoke `on_ack(displayed, window_id)`
    /// once the native overlay window confirms whether it is visibly displayed on screen.
    pub fn sync_with_ack(&mut self, spec: &OverlayRenderSpec, on_ack: Option<OverlayAckCallback>) {
        let mut effective = spec.clone();
        // Enforce non-bypassable click-through invariant and secure-input auto-suspension.
        effective.click_through = true;
        if effective.suspended_for_secure_input {
            effective.visible = false;
        }
        if on_ack.is_none() && self.last_spec == effective {
            return;
        }
        self.last_spec = effective.clone();
        #[cfg(target_os = "macos")]
        if let Some(native) = self.native.as_mut() {
            native.sync_with_ack(&effective, on_ack);
            return;
        }
        #[cfg(target_os = "linux")]
        if let Some(linux) = self.linux.as_mut() {
            linux.sync_with_ack(&effective, on_ack);
            return;
        }
        if let Some(cb) = on_ack {
            // Headless tests (`cfg!(test)`) and unsupported platforms have no native overlay:
            // confirm only when testing with a visible, non-suspended overlay spec.
            let displayed =
                cfg!(test) && effective.visible && !effective.suspended_for_secure_input;
            cb(displayed, None);
        }
    }

    /// Unconditionally hide and destroy the overlay window (revocation / shutdown).
    pub fn hide_and_close(&mut self) {
        self.last_spec = OverlayRenderSpec::default();
        #[cfg(target_os = "macos")]
        if let Some(native) = self.native.as_mut() {
            native.hide_and_close();
        }
        #[cfg(target_os = "linux")]
        if let Some(linux) = self.linux.as_mut() {
            linux.hide_and_close();
        }
    }

    pub fn last_spec(&self) -> &OverlayRenderSpec {
        &self.last_spec
    }
}

impl Drop for PresenceOverlayController {
    fn drop(&mut self) {
        self.hide_and_close();
    }
}

#[cfg(test)]
mod tests {
    use super::super::{CompanionRevocationReason, CompanionState};
    use super::{
        HidIdleSample, HidIdleSource, SecureInputState, SystemRevocationEvent,
        should_read_pasteboard,
    };

    #[test]
    fn pasteboard_change_count_skips_unchanged_ticks_and_reads_on_change_or_reset() {
        let mut last = None;
        assert!(should_read_pasteboard(&mut last, 10));
        assert_eq!(last, Some(10));
        assert!(!should_read_pasteboard(&mut last, 10));
        assert!(should_read_pasteboard(&mut last, 11));
        assert_eq!(last, Some(11));
        last = None;
        assert!(should_read_pasteboard(&mut last, 11));
    }

    #[test]
    fn secure_input_state_fails_closed_and_unverified_opt_in_clears_on_revocation() {
        assert!(!SecureInputState::Inactive.blocks_sensitive_capture(false));
        assert!(SecureInputState::Active.blocks_sensitive_capture(false));
        assert!(SecureInputState::Active.blocks_sensitive_capture(true));
        assert!(SecureInputState::Unverifiable.blocks_sensitive_capture(false));
        assert!(!SecureInputState::Unverifiable.blocks_sensitive_capture(true));

        let mut state = CompanionState::default();
        assert!(!state.allow_unverified_wayland_session);
        assert!(state.secure_input_blocks_capture(SecureInputState::Unverifiable));

        state.allow_unverified_wayland_session = true;
        state.last_hid_idle_source = Some(HidIdleSource::WaylandExtIdle);
        assert!(!state.secure_input_blocks_capture(SecureInputState::Unverifiable));
        assert!(state.secure_input_blocks_capture(SecureInputState::Active));

        state.apply_revoked(
            CompanionRevocationReason::ScreenLocked,
            Some(SystemRevocationEvent::ScreenLocked.detail().to_string()),
            "2026-12-28T07:00:00Z".into(),
        );
        assert!(!state.allow_unverified_wayland_session);
        assert_eq!(state.last_hid_idle_source, None);
        assert!(state.secure_input_blocks_capture(SecureInputState::Unverifiable));
    }

    #[test]
    fn revocation_details_are_platform_neutral_and_hid_sample_tracks_provenance() {
        for event in [
            SystemRevocationEvent::ScreenLocked,
            SystemRevocationEvent::SystemWillSleep,
            SystemRevocationEvent::DisplayAsleep,
            SystemRevocationEvent::SessionResigned,
            SystemRevocationEvent::MonitorLost,
        ] {
            assert!(!event.detail().contains("macOS"));
        }
        let sample = HidIdleSample {
            idle_secs: 3.5,
            source: HidIdleSource::PhysicalHid,
        };
        assert_eq!(sample.source, HidIdleSource::PhysicalHid);
        assert!((sample.idle_secs - 3.5).abs() < f64::EPSILON);
    }
}
