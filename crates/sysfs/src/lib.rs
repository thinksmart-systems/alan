//! AlanOS `/mnt/sys/*` file-native OS & compositor primitives (`ADR-0076`).
//!
//! Projects independent `/srv/sys-<domain>` `aP` [`alan_ap::FileServer`] trees across two
//! fault domains:
//! - Compositor domain (`win`, `security`, `input`, `clipboard`, `display`): exported by
//!   `alan-sys-compositor` (`niri` adapter in Step 2) and natively by `alan-comp` in Steps 3–4.
//! - System-host domain (`audio`, `net`, `power`): exported by `alan-sys-host`.
//!
//! Every domain follows the hybrid `aP` convention: read-only JSON `status`, metadata-only
//! offset-readable NDJSON `events` (`FileKind::Stream`), and commit-on-clunk `ctl` (`16 KiB`
//! cap, `:ro` rejected at `open` with `ErrorCode::NoAccess`).

pub mod compositor;
pub mod display;
#[cfg(unix)]
mod scm_rights;
pub mod server;
#[cfg(unix)]
pub mod service;
pub mod surface_bridge;
pub mod util;

#[cfg(all(test, unix))]
mod surface_bridge_tests;
#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicU64, Ordering};

use alan_ap::Stream;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use compositor::{
    ClipboardControlCommand, ClipboardNode, CompositorDomainServers, DisplayControlCommand,
    InputControlCommand, InputNode, SecurityControlCommand, SecurityNode, SysClipboardDomain,
    SysCompositorBackend, SysInputDomain, SysSecurityDomain, SysWinDomain, WinControlCommand,
    WinNode,
};
pub use display::{DisplayNode, SysDisplayDomain};
pub use server::{MAX_SYSFS_CTL_BYTES, SysDomainFs, SysDomainTree, SysNodeSpec};
#[cfg(unix)]
pub use service::AlanSysCompositorService;
pub use surface_bridge::{
    CompositorToShellMessage, DmaBufPlane, MAX_ROUTED_TEXT_BYTES, MAX_SURFACE_BRIDGE_FDS,
    MAX_SURFACE_BRIDGE_MSG_BYTES, MAX_SURFACE_DIMENSION, PopupSurfaceState, RoutedInputEvent,
    SURFACE_BRIDGE_PROTOCOL_VERSION, SURFACE_BRIDGE_SOCKET_NAME, ShellToCompositorMessage,
    SurfaceBridgeError, SurfaceBufferKind, SurfaceFrameDescriptor, SurfacePixelFormat,
};
#[cfg(unix)]
pub use surface_bridge::{PeerCredentials, SurfaceBridgeListener, SurfaceBridgeStream};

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

/// Canonical AlanOS `/mnt/sys/*` domains across compositor and system-host fault boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SysDomain {
    Win,
    Security,
    Input,
    Clipboard,
    Display,
    Audio,
    Net,
    Power,
}

impl SysDomain {
    /// All five domains owned by the compositor fault-domain process (`alan-sys-compositor` /
    /// `alan-comp`).
    pub const COMPOSITOR_DOMAINS: [Self; 5] = [
        Self::Win,
        Self::Security,
        Self::Input,
        Self::Clipboard,
        Self::Display,
    ];

    /// All three domains owned by the system-host fault-domain process (`alan-sys-host`).
    pub const HOST_DOMAINS: [Self; 3] = [Self::Audio, Self::Net, Self::Power];

    /// Short domain identifier used in NDJSON `events` and `/mnt/sys/<name>`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Win => "win",
            Self::Security => "security",
            Self::Input => "input",
            Self::Clipboard => "clipboard",
            Self::Display => "display",
            Self::Audio => "audio",
            Self::Net => "net",
            Self::Power => "power",
        }
    }

    /// Canonical `/srv` service handle (`sys-<domain>`).
    pub const fn srv_name(self) -> &'static str {
        match self {
            Self::Win => "sys-win",
            Self::Security => "sys-security",
            Self::Input => "sys-input",
            Self::Clipboard => "sys-clipboard",
            Self::Display => "sys-display",
            Self::Audio => "sys-audio",
            Self::Net => "sys-net",
            Self::Power => "sys-power",
        }
    }

    /// Canonical namespace mount path (`/mnt/sys/<domain>`).
    pub const fn mount_path(self) -> &'static str {
        match self {
            Self::Win => "/mnt/sys/win",
            Self::Security => "/mnt/sys/security",
            Self::Input => "/mnt/sys/input",
            Self::Clipboard => "/mnt/sys/clipboard",
            Self::Display => "/mnt/sys/display",
            Self::Audio => "/mnt/sys/audio",
            Self::Net => "/mnt/sys/net",
            Self::Power => "/mnt/sys/power",
        }
    }

    /// Unix socket filename inside `$XDG_RUNTIME_DIR/alan/sys/` (`sys-<domain>.sock`).
    pub const fn socket_filename(self) -> &'static str {
        match self {
            Self::Win => "sys-win.sock",
            Self::Security => "sys-security.sock",
            Self::Input => "sys-input.sock",
            Self::Clipboard => "sys-clipboard.sock",
            Self::Display => "sys-display.sock",
            Self::Audio => "sys-audio.sock",
            Self::Net => "sys-net.sock",
            Self::Power => "sys-power.sock",
        }
    }
}

/// Mount-scoped authority enforced at the `aP` [`FileServer`](alan_ap::FileServer) boundary.
///
/// Defaults strictly fail closed (`writable = false`, `privileged_shell = false`,
/// `allow_unverified_capture = false`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SysMountPolicy {
    /// Whether `ctl` files may be opened for writing (`false` enforces `:ro` at `open`).
    pub writable: bool,
    /// Whether shell-only privileged `ctl` verbs (`set-privacy`, `overlay-show`, `overlay-hide`,
    /// `lock`, `suspend`) are authorized on this mount.
    pub privileged_shell: bool,
    /// Whether sensitive reads (`snapshot.png`, `clipboard/{text,primary}`) are permitted while
    /// `secure_input == SecureInputState::Unverifiable` (explicit non-persistent session opt-in).
    pub allow_unverified_capture: bool,
}

impl SysMountPolicy {
    /// Construct a strictly read-only policy (`ctl` opens fail with `NoAccess`).
    pub const fn read_only() -> Self {
        Self {
            writable: false,
            privileged_shell: false,
            allow_unverified_capture: false,
        }
    }

    /// Construct a standard read-write policy without privileged shell-only verbs.
    pub const fn read_write() -> Self {
        Self {
            writable: true,
            privileged_shell: false,
            allow_unverified_capture: false,
        }
    }

    /// Construct a privileged shell policy authorizing shell-only `ctl` verbs.
    pub const fn privileged_shell() -> Self {
        Self {
            writable: true,
            privileged_shell: true,
            allow_unverified_capture: false,
        }
    }

    /// Toggle session opt-in for sensitive capture under [`SecureInputState::Unverifiable`].
    pub const fn with_allow_unverified_capture(mut self, allow: bool) -> Self {
        self.allow_unverified_capture = allow;
        self
    }
}

/// One metadata-only NDJSON record emitted on `/mnt/sys/<domain>/events`.
///
/// Events MUST NEVER carry clipboard plaintext, credentials, or raw screen pixels.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SysEvent {
    pub seq: u64,
    pub ts: String,
    pub domain: String,
    pub kind: String,
    pub data: Value,
}

/// Append-only offset-readable NDJSON event log backed by [`alan_ap::Stream`].
#[derive(Clone)]
pub struct SysEventLog {
    domain: SysDomain,
    seq: std::sync::Arc<AtomicU64>,
    stream: Stream,
}

impl SysEventLog {
    /// Create a fresh empty event log tagged with `domain`.
    pub fn new(domain: SysDomain) -> Self {
        Self {
            domain,
            seq: std::sync::Arc::new(AtomicU64::new(0)),
            stream: Stream::new(),
        }
    }

    /// Append one metadata event line and wake any blocked `events` stream readers.
    pub fn emit(&self, kind: &str, data: Value) -> u64 {
        let seq = self.seq.fetch_add(1, Ordering::AcqRel).saturating_add(1);
        let event = SysEvent {
            seq,
            ts: Utc::now().to_rfc3339(),
            domain: self.domain.as_str().to_string(),
            kind: kind.to_string(),
            data,
        };
        if let Ok(mut line) = serde_json::to_vec(&event) {
            line.push(b'\n');
            self.stream.append_sync(&line);
        }
        seq
    }

    /// Underlying [`Stream`] serving offset-resumable reads.
    pub fn stream(&self) -> Stream {
        self.stream.clone()
    }

    /// Current byte length of retained NDJSON events.
    pub fn byte_len(&self) -> u64 {
        self.stream.len_sync()
    }
}

/// Window bounding rectangle in compositor logical coordinates.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Per-window Privacy Shield posture (`PasswordInput` is compositor-owned and non-downgradable).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyShieldMode {
    #[default]
    Normal,
    Sensitive,
    PasswordInput,
}

/// Metadata projected at `/mnt/sys/win/windows/<id>/meta.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowMeta {
    pub id: String,
    pub app_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cgroup: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alan_process: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column_index: Option<u32>,
    pub rect: WindowRect,
    pub focused: bool,
    pub privacy_shield: PrivacyShieldMode,
}

/// Status snapshot projected at `/mnt/sys/win/status`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WinStatus {
    pub compositor: String,
    pub backend_connected: bool,
    pub focused_id: Option<String>,
    pub window_count: usize,
    pub privacy_shield_supported: bool,
    pub generation: u64,
    pub updated_at: String,
}

/// Session lock/sleep posture projected at `/mnt/sys/security/lock_state`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LockState {
    #[default]
    Unlocked,
    Locked,
    Sleeping,
    Resigned,
}

impl LockState {
    /// Canonical lowercase wire label used in `/mnt/sys/security/lock_state`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unlocked => "unlocked",
            Self::Locked => "locked",
            Self::Sleeping => "sleeping",
            Self::Resigned => "resigned",
        }
    }
}

/// Compositor-rendered presence overlay state projected at `/mnt/sys/security/overlay`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverlayRuntimeState {
    pub visible: bool,
    pub click_through: bool,
    #[serde(default)]
    pub tier_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_app_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor_target: Option<(i32, i32)>,
    #[serde(default)]
    pub takeover_hint: String,
    pub generation: u64,
}

/// Status snapshot projected at `/mnt/sys/security/status`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SecurityStatus {
    pub compositor: String,
    pub backend_connected: bool,
    pub secure_input: SecureInputState,
    pub secure_input_reason: String,
    pub lock_state: LockState,
    pub privacy_shield_enforced: bool,
    pub native_overlay_supported: bool,
    pub generation: u64,
    pub updated_at: String,
}

/// Provenance of `/mnt/sys/input/idle_secs`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SysIdleSource {
    LibinputPhysical,
    ExtIdleNotify,
    LogindHint,
    #[default]
    Unavailable,
}

/// Status snapshot projected at `/mnt/sys/input/status`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InputStatus {
    pub compositor: String,
    pub backend_connected: bool,
    pub idle_secs: Option<f64>,
    pub idle_source: SysIdleSource,
    pub virtual_seat_supported: bool,
    pub active_lease_id: Option<String>,
    pub generation: u64,
    pub updated_at: String,
}

/// Synthetic input request written via `/mnt/sys/input/ctl` (`act <json>`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SysInputAction {
    pub lease_id: String,
    pub kind: String,
    #[serde(default)]
    pub target: Value,
}

/// Metadata snapshot projected at `/mnt/sys/clipboard/status` (never carries plaintext).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClipboardStatus {
    pub backend_connected: bool,
    pub change_count: u64,
    pub mime_types: Vec<String>,
    pub source_app: Option<String>,
    pub sensitive_hint: bool,
    pub primary_available: bool,
    pub generation: u64,
    pub updated_at: String,
}

/// Per-output metadata projected at `/mnt/sys/display/outputs/<name>/meta.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DisplayOutputMeta {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_mhz: u32,
    pub logical_x: i32,
    pub logical_y: i32,
    pub scale: f32,
    /// Whether the output is currently mapped to a logical desktop region (enabled).
    pub enabled: bool,
    /// Authoritative DPMS power state when observed (`None` when the compositor does not report it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dpms_on: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brightness_percent: Option<u8>,
}

/// Status snapshot projected at `/mnt/sys/display/status`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DisplayStatus {
    pub compositor: String,
    pub backend_connected: bool,
    pub outputs: Vec<DisplayOutputMeta>,
    pub primary_output: Option<String>,
    pub hdr_supported: bool,
    pub generation: u64,
    pub updated_at: String,
}

/// Validate a path component naming a `/mnt/sys/*` window, output, or device entry.
pub fn valid_sys_entry_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 128
        && raw != "."
        && raw != ".."
        && !raw.contains('/')
        && !raw.contains('\\')
        && !raw.contains('\0')
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}
