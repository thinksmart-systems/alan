//! Primary-Mac Two-Tier Owner Companion (`/mnt/term`, ADR-0073 §3) for `Alan.app`.
//!
//! Pure UI-agnostic state machine, TCC pre-flight model, per-app allowlist enforcement,
//! click-through overlay state, and hard 4-trigger auto-revocation controller:
//! - Mode B default: `/mnt/term` is unmounted (`CompanionTier::Off`) until explicitly activated.
//! - Tier 1 (Read-Only): projects `/mnt/term/selection` + `/mnt/term/screen`.
//! - Tier 2 (Interactive): explicit per-app allowlist for `/mnt/term/ui/<app>`, pre-flight
//!   macOS Screen Recording & Accessibility TCC gating, and click-through screen overlay.
//! - Zero exposure of raw primary-Mac shell, terminals, Keychain, password managers, or
//!   System Settings.
//! - Hard immediate revocation on: (a) user toggle-off, (b) macOS screen lock / sleep,
//!   (c) configurable idle timeout (default 15 minutes; extended only by authenticated human
//!   presence, never agent traffic), and (d) global Takeover shortcut.

pub mod bridge;
pub mod platform;
mod store;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use nsh_ui_sdk::{AgentChoice, AgentItem};
use serde::{Deserialize, Serialize};

pub use platform::{OverlayRenderSpec, SystemRevocationEvent, TccPaneKind};
pub use store::CompanionRuntimeHandles;
pub(crate) use store::takeover_shortcut_display;

/// Default human-presence idle timeout (15 minutes, ADR-0073 §3).
pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 15 * 60;
/// Minimum user-configurable idle timeout in Settings (1 minute).
pub const MIN_UI_IDLE_TIMEOUT_SECS: u64 = 60;
/// Maximum user-configurable idle timeout (24 hours).
pub const MAX_IDLE_TIMEOUT_SECS: u64 = 24 * 60 * 60;
/// Quick-select idle timeout presets in seconds (5m, 15m default, 30m, 60m).
pub const IDLE_TIMEOUT_PRESETS_SECS: [u64; 4] = [5 * 60, 15 * 60, 30 * 60, 60 * 60];
/// Global emergency Takeover shortcut (`⌃⌥⇧⎋` on macOS, `Ctrl+Alt+Shift+Esc` on Linux).
pub const TAKEOVER_SHORTCUT_SPEC: &str = "ctrl+alt+shift+escape";

/// Two-tier primary-Mac Companion activation level (Mode B default is `Off`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionTier {
    #[default]
    Off,
    Tier1ReadOnly,
    Tier2Interactive,
}

impl CompanionTier {
    pub fn is_active(self) -> bool {
        !matches!(self, Self::Off)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off (Mode B)",
            Self::Tier1ReadOnly => "Tier 1 · Read-Only",
            Self::Tier2Interactive => "Tier 2 · Interactive",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Tier1ReadOnly => "T1 Read-Only",
            Self::Tier2Interactive => "T2 Interactive",
        }
    }

    pub fn bridge_wire_token(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Tier1ReadOnly => Some("tier1"),
            Self::Tier2Interactive => Some("tier2"),
        }
    }
}

impl AgentChoice for CompanionTier {
    fn to_wire(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Tier1ReadOnly => "tier1",
            Self::Tier2Interactive => "tier2",
        }
    }

    fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "disabled" => Some(Self::Off),
            "tier1" | "tier1_read_only" | "read_only" => Some(Self::Tier1ReadOnly),
            "tier2" | "tier2_interactive" | "interactive" => Some(Self::Tier2Interactive),
            _ => None,
        }
    }

    fn agent_items() -> Vec<AgentItem> {
        vec![
            AgentItem::new("off", "Off (Mode B)"),
            AgentItem::new("tier1", "Tier 1 · Read-Only"),
            AgentItem::new("tier2", "Tier 2 · Interactive"),
        ]
    }
}

/// Active Workstation Host attachment transport carrying `/mnt/term`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompanionTransport {
    LocalUnix {
        boot_id: String,
        runtime_dir: PathBuf,
        label: String,
    },
    IrohQuic {
        boot_id: String,
        peer_id: String,
        device_label: String,
        transport_path: String,
    },
}

impl CompanionTransport {
    pub fn boot_id(&self) -> &str {
        match self {
            Self::LocalUnix { boot_id, .. } | Self::IrohQuic { boot_id, .. } => boot_id,
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::LocalUnix { .. } => "Local Unix socket",
            Self::IrohQuic { .. } => "Remote Iroh QUIC",
        }
    }

    pub fn kind_wire(&self) -> &'static str {
        match self {
            Self::LocalUnix { .. } => "local_unix",
            Self::IrohQuic { .. } => "iroh_quic",
        }
    }

    pub fn target_label(&self) -> String {
        match self {
            Self::LocalUnix { label, .. } => label.clone(),
            Self::IrohQuic {
                device_label,
                transport_path,
                ..
            } => format!("{device_label} ({transport_path})"),
        }
    }
}

/// Observable hard revocation trigger that terminated `/mnt/term`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompanionRevocationReason {
    ClientToggleOff,
    ScreenLocked,
    IdleTimeout,
    Takeover,
    TransportDisconnected,
    TargetDetached,
    HostRevoked(String),
}

impl CompanionRevocationReason {
    pub fn wire(&self) -> String {
        match self {
            Self::ClientToggleOff => "client_toggle_off".to_string(),
            Self::ScreenLocked => "screen_locked".to_string(),
            Self::IdleTimeout => "idle_timeout".to_string(),
            Self::Takeover => "takeover".to_string(),
            Self::TransportDisconnected => "transport_disconnected".to_string(),
            Self::TargetDetached => "target_detached".to_string(),
            Self::HostRevoked(detail) => format!("host_revoked: {detail}"),
        }
    }

    pub fn from_wire(raw: &str) -> Self {
        match raw.trim() {
            "client_toggle_off" => Self::ClientToggleOff,
            "screen_locked" | "screen_lock" => Self::ScreenLocked,
            "idle_timeout" => Self::IdleTimeout,
            "takeover" => Self::Takeover,
            "transport_disconnected" | "lease_revoked" | "peer_revoked" => {
                Self::TransportDisconnected
            }
            "target_detached" => Self::TargetDetached,
            other => Self::HostRevoked(other.to_string()),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::ClientToggleOff => "Disabled by user".to_string(),
            Self::ScreenLocked => "Revoked on screen lock / sleep".to_string(),
            Self::IdleTimeout => "Revoked on idle timeout".to_string(),
            Self::Takeover => "Halted immediately by Takeover".to_string(),
            Self::TransportDisconnected => "Revoked: host transport disconnected".to_string(),
            Self::TargetDetached => "Revoked: Workstation attachment closed".to_string(),
            Self::HostRevoked(detail) => format!("Revoked by Workstation Host ({detail})"),
        }
    }
}

/// Recorded last revocation event surfaced truthfully in Settings → Companion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompanionRevocationRecord {
    pub reason: CompanionRevocationReason,
    pub detail: Option<String>,
    pub at_rfc3339: String,
}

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

/// Pre-flight macOS Screen Recording & Accessibility TCC permission status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompanionTccStatus {
    pub screen_recording: TccPermissionState,
    pub accessibility: TccPermissionState,
    pub platform_supported: bool,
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
        }
    }

    pub fn unavailable() -> Self {
        Self {
            screen_recording: TccPermissionState::Unavailable,
            accessibility: TccPermissionState::Unavailable,
            platform_supported: false,
        }
    }

    pub fn can_activate_tier2(&self) -> bool {
        self.screen_recording.is_granted() && self.accessibility.is_granted()
    }
}

/// One discovered or manually configured desktop app shown in the Tier 2 allowlist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompanionAppEntry {
    pub id: String,
    pub bundle_id: Option<String>,
    pub display_name: String,
    pub driver_label: String,
    pub prohibited_reason: Option<String>,
    pub allowed: bool,
}

impl CompanionAppEntry {
    pub fn is_prohibited(&self) -> bool {
        self.prohibited_reason.is_some()
    }
}

/// Click-through presence overlay projection synchronized with `DesktopFs` & AppKit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompanionOverlayState {
    pub enabled: bool,
    pub visible: bool,
    pub click_through: bool,
    pub suspended_for_secure_input: bool,
    pub active_app_id: Option<String>,
    pub active_action: Option<String>,
    pub cursor_target: Option<(i32, i32)>,
    pub generation: u64,
}

impl Default for CompanionOverlayState {
    fn default() -> Self {
        Self {
            enabled: false,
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

impl CompanionOverlayState {
    /// True iff the translucent click-through border/cursor indicator should be displayed now.
    pub fn effective_visible(&self, tier: CompanionTier) -> bool {
        tier == CompanionTier::Tier2Interactive
            && self.enabled
            && self.click_through
            && !self.suspended_for_secure_input
    }

    pub fn status_label(&self, tier: CompanionTier) -> &'static str {
        if tier != CompanionTier::Tier2Interactive {
            "Overlay off (Tier 1 / Mode B)"
        } else if self.suspended_for_secure_input {
            "Overlay suspended (Secure Input)"
        } else if self.effective_visible(tier) {
            "Overlay active (Click-through)"
        } else {
            "Overlay off"
        }
    }
}

/// Result of one deterministic 1-second tick of [`CompanionState`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompanionTickOutcome {
    pub expired: bool,
    pub should_refresh_host: bool,
    pub overlay_changed: bool,
}

/// UI-thread projection of primary-Mac Companion state, TCC pre-flight, allowlist, and guards.
#[derive(Clone, Debug, PartialEq)]
pub struct CompanionState {
    pub tier: CompanionTier,
    pub activating: bool,
    pub session_id: Option<String>,
    pub active_transport: Option<CompanionTransport>,
    pub idle_timeout_secs: u64,
    pub lease_expires_at_rfc3339: Option<String>,
    pub lease_expires_at_unix_ms: Option<i64>,
    pub remaining_idle_secs: u64,
    pub last_human_activity_unix_ms: Option<i64>,
    pub last_host_refresh_unix_ms: Option<i64>,
    pub last_observed_hid_idle_secs: Option<f64>,
    pub tcc: CompanionTccStatus,
    pub apps: Vec<CompanionAppEntry>,
    pub custom_app_draft: String,
    pub overlay: CompanionOverlayState,
    pub takeover_shortcut_registered: bool,
    pub screen_lock_guard_armed: bool,
    pub last_revocation: Option<CompanionRevocationRecord>,
    pub last_error: Option<String>,
}

impl Default for CompanionState {
    fn default() -> Self {
        Self {
            tier: CompanionTier::Off,
            activating: false,
            session_id: None,
            active_transport: None,
            idle_timeout_secs: DEFAULT_IDLE_TIMEOUT_SECS,
            lease_expires_at_rfc3339: None,
            lease_expires_at_unix_ms: None,
            remaining_idle_secs: 0,
            last_human_activity_unix_ms: None,
            last_host_refresh_unix_ms: None,
            last_observed_hid_idle_secs: None,
            tcc: CompanionTccStatus::unavailable(),
            apps: Vec::new(),
            custom_app_draft: String::new(),
            overlay: CompanionOverlayState::default(),
            takeover_shortcut_registered: false,
            screen_lock_guard_armed: false,
            last_revocation: None,
            last_error: None,
        }
    }
}

impl CompanionState {
    /// Currently checked non-prohibited Tier 2 allowlisted app IDs.
    pub fn allowlisted_app_ids(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .apps
            .iter()
            .filter(|a| a.allowed && !a.is_prohibited())
            .map(|a| a.id.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Apply persisted GUI preferences (`idle_timeout_secs` and saved non-prohibited allowlist)
    /// while always starting in Mode B (`CompanionTier::Off`).
    pub fn apply_saved_prefs(&mut self, idle_timeout_secs: Option<u64>, saved_apps: &[String]) {
        if let Some(secs) = idle_timeout_secs
            && (MIN_UI_IDLE_TIMEOUT_SECS..=MAX_IDLE_TIMEOUT_SECS).contains(&secs)
        {
            self.idle_timeout_secs = secs;
        }
        for raw in saved_apps {
            let trimmed = raw.trim();
            if valid_companion_app_id(trimmed)
                && classify_prohibited_app(trimmed, None, trimmed).is_none()
            {
                let _ = self.upsert_app(
                    trimmed.to_string(),
                    trimmed.contains('.').then(|| trimmed.to_string()),
                    trimmed.to_string(),
                    "Saved",
                    true,
                );
            }
        }
    }

    /// Merge live discovered running desktop apps while preserving user checkmarks and
    /// stripping any prohibited apps from the allowlist fail-closed.
    pub fn merge_discovered_apps(&mut self, discovered: Vec<platform::PlatformAppSummary>) {
        let previously_allowed: Vec<String> = self.allowlisted_app_ids();
        let mut merged: Vec<CompanionAppEntry> = Vec::new();
        for app in discovered {
            if !valid_companion_app_id(&app.id) {
                continue;
            }
            let prohibited_reason =
                classify_prohibited_app(&app.id, app.bundle_id.as_deref(), &app.display_name)
                    .map(ToString::to_string);
            let allowed = prohibited_reason.is_none()
                && previously_allowed
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(&app.id));
            let driver_label = if is_known_nsh_app(&app.id, app.bundle_id.as_deref()) {
                "nsh-agent/0.3".to_string()
            } else {
                "Accessibility".to_string()
            };
            merged.push(CompanionAppEntry {
                id: app.id,
                bundle_id: app.bundle_id,
                display_name: app.display_name,
                driver_label,
                prohibited_reason,
                allowed,
            });
        }
        // Retain explicitly allowlisted apps even if they are not currently running.
        for saved_id in previously_allowed {
            if !merged.iter().any(|a| a.id.eq_ignore_ascii_case(&saved_id)) {
                let prohibited_reason =
                    classify_prohibited_app(&saved_id, None, &saved_id).map(ToString::to_string);
                if prohibited_reason.is_none() {
                    let driver_label = if is_known_nsh_app(&saved_id, None) {
                        "nsh-agent/0.3".to_string()
                    } else {
                        "Accessibility".to_string()
                    };
                    merged.push(CompanionAppEntry {
                        id: saved_id.clone(),
                        bundle_id: saved_id.contains('.').then(|| saved_id.clone()),
                        display_name: saved_id,
                        driver_label,
                        prohibited_reason: None,
                        allowed: true,
                    });
                }
            }
        }
        merged.sort_by(|a, b| {
            a.is_prohibited()
                .cmp(&b.is_prohibited())
                .then_with(|| b.allowed.cmp(&a.allowed))
                .then_with(|| {
                    a.display_name
                        .to_ascii_lowercase()
                        .cmp(&b.display_name.to_ascii_lowercase())
                })
        });
        self.apps = merged;
    }

    fn upsert_app(
        &mut self,
        id: String,
        bundle_id: Option<String>,
        display_name: String,
        driver_label: &str,
        allowed: bool,
    ) -> Result<(), String> {
        if !valid_companion_app_id(&id) {
            return Err(format!(
                "invalid app identifier `{id}` (use letters, digits, `.`, `_`, or `-`)"
            ));
        }
        if let Some(reason) = classify_prohibited_app(&id, bundle_id.as_deref(), &display_name) {
            return Err(reason.to_string());
        }
        if let Some(existing) = self
            .apps
            .iter_mut()
            .find(|a| a.id.eq_ignore_ascii_case(&id))
        {
            if let Some(reason) = &existing.prohibited_reason {
                return Err(reason.clone());
            }
            existing.allowed = allowed;
            return Ok(());
        }
        self.apps.push(CompanionAppEntry {
            id,
            bundle_id,
            display_name,
            driver_label: driver_label.to_string(),
            prohibited_reason: None,
            allowed,
        });
        Ok(())
    }

    /// Toggle an app in the Tier 2 allowlist, rejecting structurally prohibited apps fail-closed.
    pub fn toggle_app(&mut self, app_id: &str, allow: bool) -> Result<bool, String> {
        let trimmed = app_id.trim();
        if !valid_companion_app_id(trimmed) {
            return Err(format!("invalid app identifier `{trimmed}`"));
        }
        if allow && let Some(reason) = classify_prohibited_app(trimmed, None, trimmed) {
            self.last_error = Some(reason.to_string());
            return Err(reason.to_string());
        }
        if let Some(entry) = self
            .apps
            .iter_mut()
            .find(|a| a.id.eq_ignore_ascii_case(trimmed))
        {
            if allow && let Some(reason) = entry.prohibited_reason.as_deref() {
                self.last_error = Some(reason.to_string());
                return Err(reason.to_string());
            }
            entry.allowed = allow;
            self.last_error = None;
            return Ok(entry.allowed);
        }
        if allow {
            self.upsert_app(
                trimmed.to_string(),
                trimmed.contains('.').then(|| trimmed.to_string()),
                trimmed.to_string(),
                if is_known_nsh_app(trimmed, None) {
                    "nsh-agent/0.3"
                } else {
                    "Accessibility"
                },
                true,
            )?;
            self.last_error = None;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Validate and add a custom app/bundle ID to the Tier 2 allowlist.
    pub fn add_custom_app(&mut self, raw: &str) -> Result<String, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("enter an app or bundle identifier first".into());
        }
        self.upsert_app(
            trimmed.to_string(),
            trimmed.contains('.').then(|| trimmed.to_string()),
            trimmed.to_string(),
            if is_known_nsh_app(trimmed, None) {
                "nsh-agent/0.3"
            } else {
                "Accessibility"
            },
            true,
        )?;
        self.custom_app_draft.clear();
        self.last_error = None;
        Ok(trimmed.to_string())
    }

    /// Update the configurable idle timeout (default 15 minutes).
    pub fn set_idle_timeout_secs(&mut self, secs: u64) -> Result<(), String> {
        if !(MIN_UI_IDLE_TIMEOUT_SECS..=MAX_IDLE_TIMEOUT_SECS).contains(&secs) {
            return Err(format!(
                "idle timeout must be between {MIN_UI_IDLE_TIMEOUT_SECS}s and {MAX_IDLE_TIMEOUT_SECS}s"
            ));
        }
        self.idle_timeout_secs = secs;
        self.last_error = None;
        Ok(())
    }

    /// Validate preconditions before activating Tier 1 or Tier 2 over `target`.
    pub fn validate_activation(
        &self,
        tier: CompanionTier,
        target: Option<&CompanionTransport>,
    ) -> Result<Vec<String>, String> {
        if tier == CompanionTier::Off {
            return Ok(Vec::new());
        }
        if target.is_none() {
            return Err(
                "No live local or remote Workstation Host is attached. Open a local host or attach a paired remote Workstation first."
                    .into(),
            );
        }
        if tier == CompanionTier::Tier2Interactive {
            if !self.tcc.platform_supported {
                return Err(
                    "Tier 2 interactive UI control requires macOS Screen Recording and Accessibility permissions (unavailable on Linux)."
                        .into(),
                );
            }
            if !self.tcc.can_activate_tier2() {
                let mut missing = Vec::new();
                if !self.tcc.screen_recording.is_granted() {
                    missing.push("Screen Recording");
                }
                if !self.tcc.accessibility.is_granted() {
                    missing.push("Accessibility");
                }
                return Err(format!(
                    "Grant macOS {} permission(s) before enabling Tier 2 interactive companion.",
                    missing.join(" and ")
                ));
            }
            let allowlisted = self.allowlisted_app_ids();
            if allowlisted.is_empty() {
                return Err(
                    "Select at least one allowed app below before enabling Tier 2 interactive companion."
                        .into(),
                );
            }
            for app in &allowlisted {
                if let Some(reason) = classify_prohibited_app(app, None, app) {
                    return Err(reason.to_string());
                }
            }
            return Ok(allowlisted);
        }
        Ok(Vec::new())
    }

    /// Transition state when the bridge confirms `/mnt/term` is mounted on the Workstation Host.
    #[allow(
        clippy::too_many_arguments,
        reason = "applies full bridge CompanionReady payload atomically in one state transition"
    )]
    pub fn apply_activated(
        &mut self,
        session_id: String,
        tier: CompanionTier,
        transport: CompanionTransport,
        lease_expires_at_rfc3339: String,
        idle_timeout_secs: u64,
        now_ms: i64,
        secure_input_active: bool,
    ) {
        self.activating = false;
        self.tier = tier;
        self.session_id = Some(session_id);
        self.active_transport = Some(transport);
        self.idle_timeout_secs = idle_timeout_secs.max(1);
        self.lease_expires_at_rfc3339 = Some(lease_expires_at_rfc3339);
        let timeout_ms = i64::try_from(self.idle_timeout_secs)
            .unwrap_or(i64::MAX / 1000)
            .saturating_mul(1000);
        self.lease_expires_at_unix_ms = Some(now_ms.saturating_add(timeout_ms));
        self.remaining_idle_secs = self.idle_timeout_secs;
        self.last_human_activity_unix_ms = Some(now_ms);
        self.last_host_refresh_unix_ms = Some(now_ms);
        self.last_observed_hid_idle_secs = None;
        self.last_error = None;
        self.overlay = CompanionOverlayState {
            enabled: tier == CompanionTier::Tier2Interactive,
            visible: tier == CompanionTier::Tier2Interactive && !secure_input_active,
            click_through: true,
            suspended_for_secure_input: secure_input_active,
            active_app_id: None,
            active_action: None,
            cursor_target: None,
            generation: self.overlay.generation.saturating_add(1),
        };
    }

    /// Record authenticated human presence activity (never invoked by agent traffic).
    pub fn record_human_activity(&mut self, now_ms: i64) -> bool {
        if !self.tier.is_active() {
            return false;
        }
        if self
            .lease_expires_at_unix_ms
            .is_some_and(|exp| now_ms >= exp)
        {
            return false;
        }
        let timeout_ms = i64::try_from(self.idle_timeout_secs)
            .unwrap_or(i64::MAX / 1000)
            .saturating_mul(1000);
        self.last_human_activity_unix_ms = Some(now_ms);
        self.lease_expires_at_unix_ms = Some(now_ms.saturating_add(timeout_ms));
        self.remaining_idle_secs = self.idle_timeout_secs;
        true
    }

    /// Advance countdown, detect authentic hardware HID human presence, update secure-input
    /// overlay suspension, and report whether the idle timeout has expired.
    pub fn tick(
        &mut self,
        now_ms: i64,
        hid_idle_secs: Option<f64>,
        secure_input_active: bool,
    ) -> CompanionTickOutcome {
        if !self.tier.is_active() {
            return CompanionTickOutcome::default();
        }
        let mut outcome = CompanionTickOutcome::default();

        // 1. Automatic secure-input overlay suspension.
        let prev_vis = self.overlay.effective_visible(self.tier);
        if self.overlay.suspended_for_secure_input != secure_input_active {
            self.overlay.suspended_for_secure_input = secure_input_active;
            self.overlay.visible = self.overlay.effective_visible(self.tier);
            outcome.overlay_changed = true;
        } else if self.overlay.visible != prev_vis {
            self.overlay.visible = prev_vis;
            outcome.overlay_changed = true;
        }

        // 2. Check idle expiry BEFORE accepting a new refresh so an already-expired lease
        //    never silently resurrects itself.
        if let Some(exp_ms) = self.lease_expires_at_unix_ms
            && now_ms >= exp_ms
        {
            self.remaining_idle_secs = 0;
            outcome.expired = true;
            return outcome;
        }

        // 3. Detect real hardware HID human presence (kCGEventSourceStateHIDSystemState ignores
        //    synthetic CGEvent agent actions). Refresh host deadline at most once every 5s.
        if let Some(idle_secs) = hid_idle_secs
            && idle_secs.is_finite()
            && idle_secs >= 0.0
        {
            let human_moved = match self.last_observed_hid_idle_secs {
                Some(prev) => idle_secs + 0.05 < prev || idle_secs < 1.2,
                None => idle_secs < 1.2,
            };
            self.last_observed_hid_idle_secs = Some(idle_secs);
            if human_moved && self.record_human_activity(now_ms) {
                let due_for_host_refresh = self
                    .last_host_refresh_unix_ms
                    .is_none_or(|last| now_ms.saturating_sub(last) >= 5_000);
                if due_for_host_refresh {
                    self.last_host_refresh_unix_ms = Some(now_ms);
                    outcome.should_refresh_host = true;
                }
            }
        }

        if let Some(exp_ms) = self.lease_expires_at_unix_ms {
            let rem_ms = exp_ms.saturating_sub(now_ms).max(0);
            self.remaining_idle_secs = ((rem_ms + 999) / 1000) as u64;
        }
        outcome
    }

    /// Merge live overlay updates forwarded from `DesktopFs` during Tier 2 actuation.
    pub fn apply_bridge_overlay(&mut self, incoming: CompanionOverlayState) {
        if self.tier != CompanionTier::Tier2Interactive {
            self.overlay = CompanionOverlayState::default();
            return;
        }
        let suspended =
            self.overlay.suspended_for_secure_input || incoming.suspended_for_secure_input;
        self.overlay = CompanionOverlayState {
            enabled: true,
            visible: !suspended,
            click_through: true,
            suspended_for_secure_input: suspended,
            active_app_id: incoming.active_app_id,
            active_action: incoming.active_action,
            cursor_target: incoming.cursor_target,
            generation: incoming.generation.max(self.overlay.generation + 1),
        };
    }

    /// Build the exact render specification consumed by the isolated platform overlay controller.
    pub fn overlay_render_spec(&self, takeover_hint: String) -> OverlayRenderSpec {
        OverlayRenderSpec {
            visible: self.overlay.effective_visible(self.tier),
            click_through: true,
            suspended_for_secure_input: self.overlay.suspended_for_secure_input,
            tier_label: self.tier.short_label().to_string(),
            active_app_id: self.overlay.active_app_id.clone(),
            active_action: self.overlay.active_action.clone(),
            cursor_target: self.overlay.cursor_target,
            takeover_hint,
        }
    }

    /// Apply immediate hard revocation, returning to Mode B (`Off`) and hiding the overlay.
    pub fn apply_revoked(
        &mut self,
        reason: CompanionRevocationReason,
        detail: Option<String>,
        at_rfc3339: String,
    ) {
        self.activating = false;
        self.tier = CompanionTier::Off;
        self.session_id = None;
        self.active_transport = None;
        self.lease_expires_at_rfc3339 = None;
        self.lease_expires_at_unix_ms = None;
        self.remaining_idle_secs = 0;
        self.last_observed_hid_idle_secs = None;
        self.overlay = CompanionOverlayState::default();
        self.last_revocation = Some(CompanionRevocationRecord {
            reason,
            detail,
            at_rfc3339,
        });
    }
}

/// Format remaining idle lease seconds as compact tabular countdown (`MM:SS` or `HH:MM:SS`).
pub fn format_countdown(secs: u64) -> String {
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    let rem = secs % 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{rem:02}")
    } else {
        format!("{mins:02}:{rem:02}")
    }
}

/// Format an idle timeout preset duration (`5 min`, `15 min`, `30 min`, `60 min`).
pub fn format_timeout_preset(secs: u64) -> String {
    if secs >= 3600 && secs.is_multiple_of(3600) {
        format!("{} hr", secs / 3600)
    } else {
        format!("{} min", secs.div_ceil(60))
    }
}

/// Validate a companion app/bundle identifier (mirrors `desktopfs::valid_app_id`).
pub fn valid_companion_app_id(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 128
        && trimmed != "."
        && trimmed != ".."
        && !trimmed.contains("..")
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn is_known_nsh_app(app_id: &str, bundle_id: Option<&str>) -> bool {
    let checks = [Some(app_id), bundle_id];
    checks.into_iter().flatten().any(|raw| {
        let lower = raw.trim().to_ascii_lowercase();
        lower.starts_with("systems.thinksmart.")
            || matches!(lower.as_str(), "cadio" | "m3" | "slowpage" | "alan-gui")
    })
}

/// Structurally prohibit raw primary-Mac shells, terminals, Keychain Access, password managers,
/// macOS System Settings, and security dialogs from Tier 2 `/mnt/term/ui/<app>` (ADR-0073 §2 & §3).
pub fn classify_prohibited_app(
    app_id: &str,
    bundle_id: Option<&str>,
    display_name: &str,
) -> Option<&'static str> {
    let id_lower = app_id.trim().to_ascii_lowercase();
    let bundle_lower = bundle_id.unwrap_or("").trim().to_ascii_lowercase();
    let name_lower = display_name.trim().to_ascii_lowercase();

    if matches!(
        id_lower.as_str(),
        "sh" | "bash" | "zsh" | "fish" | "shell" | "login" | "ssh" | "sudo" | "su"
    ) {
        return Some("Blocked: raw primary-Mac shell is never exported over /mnt/term");
    }

    let haystack = [
        id_lower.as_str(),
        bundle_lower.as_str(),
        name_lower.as_str(),
    ];
    for s in haystack {
        if s.is_empty() {
            continue;
        }
        if matches!(
            s,
            "com.apple.terminal"
                | "com.googlecode.iterm2"
                | "com.mitchellh.ghostty"
                | "net.kovidgoyal.kitty"
                | "com.github.wez.wezterm"
                | "org.alacritty"
                | "dev.warp.warp-stable"
                | "co.zeit.hyper"
                | "terminal"
                | "iterm"
                | "iterm2"
                | "ghostty"
                | "kitty"
                | "wezterm"
                | "alacritty"
                | "warp"
        ) || s.contains("terminal")
        {
            return Some("Blocked: terminal & shell apps are never exported over /mnt/term");
        }
        if s.contains("keychain")
            || s == "com.apple.keychainaccess"
            || s == "com.apple.securityagent"
            || s == "com.apple.localauthenticationuiagent"
            || s.contains("securityagent")
        {
            return Some("Blocked: Keychain & OS security dialogs are never exported");
        }
        if s.contains("1password")
            || s.contains("bitwarden")
            || s.contains("keepass")
            || s.contains("dashlane")
            || s.contains("lastpass")
            || s.contains("enpass")
            || s == "com.apple.passwords"
            || s == "passwords"
        {
            return Some("Blocked: password managers & credentials are never exported");
        }
        if s == "com.apple.systempreferences"
            || s == "com.apple.preferences"
            || s == "system settings"
            || s == "system preferences"
        {
            return Some("Blocked: macOS System Settings is never exported over /mnt/term");
        }
    }
    None
}
