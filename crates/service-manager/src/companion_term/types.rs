//! Domain types, tiers, TCC permission state, idle-timeout bounds, and prohibited-surface
//! classification for Owner Companion `/mnt/term` projection (ADR-0073 §3).

use std::fmt;
use std::time::Duration;

use alan_ap::ErrorCode;
use alan_kernel::Access;
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::desktopfs::{
    OverlayState, SensitiveSurfaceKind, SensitiveSurfaceMatch, classify_sensitive_app,
};

/// Canonical mount point for the Owner Companion reverse projection inside `Personal` Root.
pub const COMPANION_TERM_MOUNT_PATH: &str = "/mnt/term";

/// Default human-presence idle timeout for `/mnt/term` companion mode (15 minutes, ADR-0073 §3).
pub const DEFAULT_COMPANION_IDLE_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Minimum configurable idle timeout (50 ms; prevents zero-duration busy loops while permitting
/// fast deterministic expiry tests).
pub const MIN_COMPANION_IDLE_TIMEOUT: Duration = Duration::from_millis(50);

/// Maximum configurable idle timeout (24 hours).
pub const MAX_COMPANION_IDLE_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

/// Explicit two-tier Owner Companion activation level (ADR-0073 §3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionTier {
    /// Tier 1 (one-click read-only): exposes `/mnt/term/{status,selection,screen}` only;
    /// `/mnt/term/ui/` is unavailable and kernel mount access is clamped to `ReadOnly`.
    #[default]
    Tier1ReadOnly,
    /// Tier 2 (per-app allowlist + TCC + visible overlay): additionally exposes
    /// `/mnt/term/ui/<app>/{meta.json,snapshot,act,ctl}` for explicitly allowlisted non-prohibited apps.
    Tier2Interactive,
}

impl CompanionTier {
    /// Parse compact wire token (`"tier1"` or `"tier2"`) carried on `alan/ap/1` `companion` headers.
    pub fn parse_wire_token(token: &str) -> Result<Self, ErrorCode> {
        match token.trim() {
            "tier1" | "tier1_read_only" => Ok(Self::Tier1ReadOnly),
            "tier2" | "tier2_interactive" => Ok(Self::Tier2Interactive),
            _ => Err(ErrorCode::BadRequest),
        }
    }

    /// Canonical wire token for `alan/ap/1` `companion` stream headers.
    pub const fn as_wire_token(self) -> &'static str {
        match self {
            Self::Tier1ReadOnly => "tier1",
            Self::Tier2Interactive => "tier2",
        }
    }

    /// Kernel [`Access`] enforced on `Personal` Root's `/mnt/term` mount point.
    pub const fn to_kernel_access(self) -> Access {
        match self {
            Self::Tier1ReadOnly => Access::ReadOnly,
            Self::Tier2Interactive => Access::ReadWrite,
        }
    }
}

/// Transport carrying an active Owner Companion reverse `aP` channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionTransportKind {
    /// Local same-user Unix domain socket (`namespace.ap.sock` / Phase B Local VM attachment).
    LocalUnix,
    /// Authenticated ADR-0072 Iroh QUIC stream (`alan/ap/1` from `PeerRole::OwnerCompanion`).
    IrohQuic,
}

/// Observable reason why an Owner Companion `/mnt/term` projection was immediately revoked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionRevocationReason {
    /// User toggled companion mode off on the primary Mac.
    ClientToggleOff,
    /// Primary Mac screen locked or entered sleep.
    ScreenLocked,
    /// Configurable human-presence idle timeout elapsed (default 15 minutes).
    IdleTimeout,
    /// Global Takeover hotkey or explicit Takeover command halted companion access.
    Takeover,
    /// Underlying local Unix socket or Iroh QUIC stream closed or disconnected.
    TransportDisconnected,
    /// Backing ADR-0072 remote attachment lease detached, expired, or was revoked.
    LeaseRevoked,
    /// Paired remote peer was revoked from the Host Store allowlist.
    PeerRevoked,
    /// Superseded atomically by a newer companion activation from the owner.
    ReplacedByNewMount,
    /// Explicitly revoked on the Workstation Host command plane or during shutdown.
    ExplicitHostRevoke(String),
}

impl fmt::Display for CompanionRevocationReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClientToggleOff => write!(f, "client_toggle_off"),
            Self::ScreenLocked => write!(f, "screen_locked"),
            Self::IdleTimeout => write!(f, "idle_timeout"),
            Self::Takeover => write!(f, "takeover"),
            Self::TransportDisconnected => write!(f, "transport_disconnected"),
            Self::LeaseRevoked => write!(f, "lease_revoked"),
            Self::PeerRevoked => write!(f, "peer_revoked"),
            Self::ReplacedByNewMount => write!(f, "replaced_by_new_mount"),
            Self::ExplicitHostRevoke(detail) if detail.trim().is_empty() => {
                write!(f, "explicit_host_revoke")
            }
            Self::ExplicitHostRevoke(detail) => write!(f, "explicit_host_revoke: {detail}"),
        }
    }
}

/// Primary-Mac macOS TCC permission posture required by Tier 1 / Tier 2 companion projection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanionTccPermissions {
    /// macOS Screen Recording permission (required for `/mnt/term/screen` and Tier 2).
    pub screen_recording: bool,
    /// macOS Accessibility permission (required for Tier 2 `/mnt/term/ui/<app>`).
    pub accessibility: bool,
}

impl Default for CompanionTccPermissions {
    fn default() -> Self {
        Self {
            screen_recording: true,
            accessibility: true,
        }
    }
}

/// Snapshot projected at `/mnt/term/selection` (Tier 1 read-only clipboard & active selection).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanionSelectionSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipboard_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_selection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_window_title: Option<String>,
    pub captured_at: String,
}

impl CompanionSelectionSnapshot {
    /// Construct a fresh selection snapshot stamped with the current UTC timestamp.
    pub fn new(
        clipboard_text: Option<String>,
        active_selection: Option<String>,
        source_app: Option<String>,
        source_window_title: Option<String>,
    ) -> Self {
        Self {
            clipboard_text,
            active_selection,
            source_app,
            source_window_title,
            captured_at: Utc::now().to_rfc3339(),
        }
    }
}

/// Client-side configuration for constructing a bounded [`super::CompanionTermFs`].
#[derive(Clone, Debug)]
pub struct CompanionTermConfig {
    /// Requested companion activation tier (defaults to Tier 1 read-only).
    pub tier: CompanionTier,
    /// Configurable idle timeout before automatic revocation (defaults to 15 minutes).
    pub idle_timeout: Duration,
    /// Primary-Mac TCC permission posture.
    pub tcc: CompanionTccPermissions,
    /// Optional initial clipboard/selection snapshot for `/mnt/term/selection`.
    pub initial_selection: Option<CompanionSelectionSnapshot>,
}

impl Default for CompanionTermConfig {
    fn default() -> Self {
        Self {
            tier: CompanionTier::Tier1ReadOnly,
            idle_timeout: DEFAULT_COMPANION_IDLE_TIMEOUT,
            tcc: CompanionTccPermissions::default(),
            initial_selection: None,
        }
    }
}

impl CompanionTermConfig {
    /// Construct a Tier 1 read-only companion config with the default 15-minute idle timeout.
    pub fn tier1_read_only() -> Self {
        Self::default()
    }

    /// Construct a Tier 2 interactive companion config with the default 15-minute idle timeout.
    pub fn tier2_interactive() -> Self {
        Self {
            tier: CompanionTier::Tier2Interactive,
            ..Self::default()
        }
    }

    /// Override the configurable idle timeout (validated against min/max bounds at construction).
    pub fn with_idle_timeout(mut self, idle_timeout: Duration) -> Self {
        self.idle_timeout = idle_timeout;
        self
    }

    /// Override primary-Mac TCC permissions.
    pub fn with_tcc(mut self, tcc: CompanionTccPermissions) -> Self {
        self.tcc = tcc;
        self
    }

    /// Seed an initial `/mnt/term/selection` snapshot.
    pub fn with_initial_selection(mut self, selection: CompanionSelectionSnapshot) -> Self {
        self.initial_selection = Some(selection);
        self
    }
}

/// Validate that `idle_timeout` falls inside `[MIN_COMPANION_IDLE_TIMEOUT, MAX_COMPANION_IDLE_TIMEOUT]`.
pub(crate) fn validate_idle_timeout(timeout: Duration) -> Result<Duration, ErrorCode> {
    if timeout < MIN_COMPANION_IDLE_TIMEOUT || timeout > MAX_COMPANION_IDLE_TIMEOUT {
        return Err(ErrorCode::BadRequest);
    }
    Ok(timeout)
}

/// Status document projected at `/mnt/term/status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanionTermStatus {
    pub active: bool,
    pub tier: CompanionTier,
    pub lease_expires_at: String,
    pub idle_timeout_secs: u64,
    pub idle_timeout_ms: u64,
    pub overlay: OverlayState,
    #[serde(default)]
    pub allowlisted_apps: Vec<String>,
    pub tcc: CompanionTccPermissions,
    pub takeover_active: bool,
    pub revoked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revocation_reason: Option<String>,
}

/// Wire request sent over local Unix sockets (`LocalRequest::MountCompanionTerm`) to project
/// an opt-in Owner Companion `/mnt/term` tree into `Personal` Root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanionMountRequest {
    pub tier: CompanionTier,
    /// Optional idle timeout in milliseconds (defaults to 15 minutes = 900_000 ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_timeout_ms: Option<u64>,
    /// Human-readable primary-Mac device label.
    #[serde(default)]
    pub device_label: String,
}

impl CompanionMountRequest {
    /// Resolve and validate the effective idle timeout [`Duration`].
    pub fn resolved_idle_timeout(&self) -> Result<Duration, ErrorCode> {
        let timeout = match self.idle_timeout_ms {
            Some(ms) => Duration::from_millis(ms),
            None => DEFAULT_COMPANION_IDLE_TIMEOUT,
        };
        validate_idle_timeout(timeout)
    }
}

/// Internal validated mount specification passed to [`super::OwnerCompanionManager::mount_companion`].
#[derive(Clone, Debug)]
pub struct CompanionMountSpec {
    pub tier: CompanionTier,
    pub transport: CompanionTransportKind,
    pub peer_id: Option<String>,
    pub device_label: String,
    pub lease_id: Option<String>,
    pub idle_timeout: Duration,
}

/// Server-side observable status of `Personal` Root's `/mnt/term` companion projection.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanionMountStatus {
    pub mounted: bool,
    pub mount_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_pid: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<CompanionTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<CompanionTransportKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mounted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_revocation_reason: Option<String>,
}

/// Classify applications structurally prohibited from `/mnt/term/ui/<app>` (ADR-0073 §2 & §3).
///
/// Primary-Mac shells/terminals, OS Keychain/credential prompts, password managers, and
/// macOS System Settings are never exportable through `/mnt/term`.
pub fn is_prohibited_companion_app(
    app_id: &str,
    bundle_id: Option<&str>,
    display_name: &str,
) -> Option<SensitiveSurfaceMatch> {
    let lower_id = app_id.trim().to_ascii_lowercase();
    if matches!(
        lower_id.as_str(),
        "sh" | "bash" | "zsh" | "fish" | "shell" | "login" | "ssh" | "sudo" | "su"
    ) {
        return Some(SensitiveSurfaceMatch {
            kind: SensitiveSurfaceKind::TerminalOrShell,
            reason: format!("raw primary-Mac shell `{app_id}` is prohibited over /mnt/term"),
        });
    }
    let matched = classify_sensitive_app(app_id, bundle_id, display_name)?;
    match matched.kind {
        SensitiveSurfaceKind::TerminalOrShell
        | SensitiveSurfaceKind::KeychainAndCredentials
        | SensitiveSurfaceKind::PasswordManager
        | SensitiveSurfaceKind::SystemSettings
        | SensitiveSurfaceKind::SecurityDialog => Some(matched),
    }
}
