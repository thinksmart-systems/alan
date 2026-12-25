//! Per-app allowlists, sensitive-surface guards, action fingerprinting, and `ctl` parsing
//! for `/mnt/desktop`.

use std::collections::BTreeSet;

use alan_ap::ErrorCode;
use sha2::{Digest, Sha256};

use super::types::{DesktopActionRequest, DesktopAppRecord, DesktopWindowInfo};

/// Validate an application identifier segment under `apps/<id>`.
pub fn valid_app_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id != "."
        && id != ".."
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Normalize an app or bundle identifier for case-insensitive allowlist matching.
pub fn normalize_app_key(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

/// Explicit per-app allowlist (empty = fail closed for all apps).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppAllowlist {
    entries: BTreeSet<String>,
}

impl AppAllowlist {
    /// Construct an empty fail-closed allowlist.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert an app or bundle identifier if valid.
    pub fn insert(&mut self, raw: &str) -> Result<String, ErrorCode> {
        let trimmed = raw.trim();
        if !valid_app_id(trimmed) {
            return Err(ErrorCode::BadRequest);
        }
        let normalized = normalize_app_key(trimmed);
        self.entries.insert(normalized.clone());
        Ok(normalized)
    }

    /// Remove an app or bundle identifier from the allowlist.
    pub fn remove(&mut self, raw: &str) -> bool {
        self.entries.remove(&normalize_app_key(raw))
    }

    /// Clear all allowlisted apps.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Whether the allowlist currently contains zero entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `app_id` or optional `bundle_id` is explicitly allowlisted.
    pub fn allows(&self, app_id: &str, bundle_id: Option<&str>) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        if self.entries.contains(&normalize_app_key(app_id)) {
            return true;
        }
        bundle_id.is_some_and(|bundle| self.entries.contains(&normalize_app_key(bundle)))
    }

    /// Sorted list of allowlisted app keys.
    pub fn list(&self) -> Vec<String> {
        self.entries.iter().cloned().collect()
    }
}

/// Category of security-sensitive surface that cannot be actuated autonomously.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensitiveSurfaceKind {
    /// OS system settings / preferences panes (TCC, privacy, users, networking).
    SystemSettings,
    /// OS Keychain, Apple Passwords, SecurityAgent, and authentication prompts.
    KeychainAndCredentials,
    /// Third-party password managers and credential vaults.
    PasswordManager,
    /// Terminal emulators and raw host shell applications.
    TerminalOrShell,
    /// Security, authentication, or credential dialogs inside an otherwise allowlisted app.
    SecurityDialog,
}

impl SensitiveSurfaceKind {
    /// Whether this sensitive surface also gates `snapshot` reads to avoid leaking credentials.
    pub fn gates_snapshot(self) -> bool {
        matches!(
            self,
            Self::KeychainAndCredentials | Self::PasswordManager | Self::SecurityDialog
        )
    }

    /// Stable machine-readable label for status/receipt reporting.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SystemSettings => "system_settings",
            Self::KeychainAndCredentials => "keychain_and_credentials",
            Self::PasswordManager => "password_manager",
            Self::TerminalOrShell => "terminal_or_shell",
            Self::SecurityDialog => "security_dialog",
        }
    }
}

/// Result of classifying a security-sensitive app or window surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensitiveSurfaceMatch {
    pub kind: SensitiveSurfaceKind,
    pub reason: String,
}

const SYSTEM_SETTINGS_EXACT: &[&str] = &[
    "com.apple.systempreferences",
    "com.apple.preferences",
    "system-settings",
    "system_settings",
    "systemsettings",
    "system settings",
    "system preferences",
    "systempreferences",
];

const KEYCHAIN_AND_AUTH_EXACT: &[&str] = &[
    "com.apple.keychainaccess",
    "com.apple.passwords",
    "com.apple.securityagent",
    "com.apple.localauthenticationuiagent",
    "com.apple.coreauthentication",
    "com.apple.coreservicesuiagent",
    "com.apple.authkit",
    "keychain-access",
    "keychain_access",
    "keychainaccess",
    "keychain access",
    "passwords",
    "securityagent",
];

const PASSWORD_MANAGER_TOKENS: &[&str] = &[
    "1password",
    "agilebits",
    "bitwarden",
    "keepass",
    "keepassxc",
    "dashlane",
    "lastpass",
    "enpass",
    "protonpass",
    "me.proton.pass",
    "nordpass",
    "roboform",
    "keepersecurity",
    "secrets.app",
];

const TERMINAL_APP_EXACT: &[&str] = &[
    "com.apple.terminal",
    "terminal",
    "com.googlecode.iterm2",
    "iterm",
    "iterm2",
    "com.mitchellh.ghostty",
    "ghostty",
    "net.kovidgoyal.kitty",
    "kitty",
    "com.github.wez.wezterm",
    "wezterm",
    "org.alacritty",
    "alacritty",
    "dev.warp.warp-stable",
    "warp",
    "co.zeit.hyper",
    "hyper",
    "org.tabby",
    "com.raphaelamorim.rio",
];

const SENSITIVE_WINDOW_TITLE_TOKENS: &[&str] = &[
    "keychain",
    "enter password",
    "enter your password",
    "password required",
    "unlock vault",
    "touch id",
    "apple pay",
    "authentication required",
    "wants to make changes",
    "wants to use your confidential information",
    "privacy & security",
    "security & privacy",
    "passkey",
    "two-factor",
    "2fa verification",
    "one-time passcode",
    "sudo password",
];

/// Classify whether an application identity denotes a sensitive system, credential,
/// password manager, or terminal/shell surface.
pub fn classify_sensitive_app(
    app_id: &str,
    bundle_id: Option<&str>,
    display_name: &str,
) -> Option<SensitiveSurfaceMatch> {
    let candidates = [
        normalize_app_key(app_id),
        bundle_id.map(normalize_app_key).unwrap_or_default(),
        normalize_app_key(display_name),
    ];

    for cand in candidates.iter().filter(|c| !c.is_empty()) {
        if SYSTEM_SETTINGS_EXACT.iter().any(|pat| cand == pat)
            || cand.starts_with("com.apple.systempreferences.")
        {
            return Some(SensitiveSurfaceMatch {
                kind: SensitiveSurfaceKind::SystemSettings,
                reason: format!(
                    "target `{app_id}` is macOS System Settings and requires explicit human Yield"
                ),
            });
        }
        if KEYCHAIN_AND_AUTH_EXACT.iter().any(|pat| cand == pat)
            || cand.starts_with("com.apple.keychain")
            || cand.starts_with("com.apple.securityagent")
        {
            return Some(SensitiveSurfaceMatch {
                kind: SensitiveSurfaceKind::KeychainAndCredentials,
                reason: format!(
                    "target `{app_id}` is a system credential/Keychain surface and requires explicit human Yield"
                ),
            });
        }
        if PASSWORD_MANAGER_TOKENS.iter().any(|tok| cand.contains(tok)) {
            return Some(SensitiveSurfaceMatch {
                kind: SensitiveSurfaceKind::PasswordManager,
                reason: format!(
                    "target `{app_id}` is a password manager surface and requires explicit human Yield"
                ),
            });
        }
        if TERMINAL_APP_EXACT.iter().any(|pat| cand == pat) {
            return Some(SensitiveSurfaceMatch {
                kind: SensitiveSurfaceKind::TerminalOrShell,
                reason: format!(
                    "target `{app_id}` is a Terminal/shell app and requires explicit human Yield"
                ),
            });
        }
    }
    None
}

/// Classify whether a window title indicates an account, credential, or OS security dialog.
pub fn classify_sensitive_window(title: &str) -> Option<SensitiveSurfaceMatch> {
    let lower = title.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    for token in SENSITIVE_WINDOW_TITLE_TOKENS {
        if lower.contains(token) {
            return Some(SensitiveSurfaceMatch {
                kind: SensitiveSurfaceKind::SecurityDialog,
                reason: format!(
                    "window title matches sensitive security/credential dialog (`{token}`) and requires explicit human Yield"
                ),
            });
        }
    }
    None
}

/// Deterministic SHA-256 fingerprint binding a single-use human Yield approval strictly to
/// one `(app_id, action payload)` pair (excluding Yield approval ID fields).
pub fn action_fingerprint(app_id: &str, request: &DesktopActionRequest) -> String {
    let mut normalized = request.clone();
    normalized.human_yield_approval_id = None;
    normalized.human_yield_approval_ids.clear();
    let payload = serde_json::to_vec(&normalized).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(normalize_app_key(app_id).as_bytes());
    hasher.update(b"\0");
    hasher.update(&payload);
    hex::encode(hasher.finalize())
}

/// Deterministic SHA-256 fingerprint for a sensitive per-app `snapshot` Yield request.
pub fn snapshot_fingerprint(app_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"snapshot\0");
    hasher.update(normalize_app_key(app_id).as_bytes());
    hex::encode(hasher.finalize())
}

/// Deterministic SHA-256 fingerprint for a per-app `ctl` verb Yield request.
pub fn app_ctl_fingerprint(app_id: &str, verb: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"app-ctl\0");
    hasher.update(normalize_app_key(app_id).as_bytes());
    hasher.update(b"\0");
    hasher.update(verb.trim().as_bytes());
    hex::encode(hasher.finalize())
}

/// Parse a single-line UTF-8 control command written to `ctl`.
pub fn parse_single_line_ctl(bytes: &[u8]) -> Result<String, ErrorCode> {
    let text = std::str::from_utf8(bytes).map_err(|_| ErrorCode::BadRequest)?;
    if text.contains('\0') {
        return Err(ErrorCode::BadRequest);
    }
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return Err(ErrorCode::BadRequest);
    }
    Ok(trimmed.to_string())
}

/// Narrowing-only top-level `/mnt/desktop/ctl` commands accepted over `aP`.
///
/// Authority-widening verbs (`allow`, `resume`, `approve-yield`, `overlay off`, `taint off`)
/// are strictly Host-only operations and fail closed with [`ErrorCode::NoAccess`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopCtlCommand {
    Refresh,
    Takeover { reason: String },
    Cancel,
    Disallow(String),
    Taint,
}

/// Parse a top-level `/mnt/desktop/ctl` command, enforcing narrowing-only authority.
pub fn parse_top_ctl(bytes: &[u8]) -> Result<TopCtlCommand, ErrorCode> {
    let line = parse_single_line_ctl(bytes)?;
    let mut parts = line.split_whitespace();
    let Some(verb) = parts.next() else {
        return Err(ErrorCode::BadRequest);
    };
    match verb {
        "refresh" => {
            if parts.next().is_some() {
                return Err(ErrorCode::BadRequest);
            }
            Ok(TopCtlCommand::Refresh)
        }
        "takeover" => {
            let reason = parts.collect::<Vec<_>>().join(" ");
            let reason = if reason.is_empty() {
                "takeover requested via /mnt/desktop/ctl".to_string()
            } else {
                reason
            };
            Ok(TopCtlCommand::Takeover { reason })
        }
        "cancel" => {
            if parts.next().is_some() {
                return Err(ErrorCode::BadRequest);
            }
            Ok(TopCtlCommand::Cancel)
        }
        "disallow" => {
            let Some(app_id) = parts.next() else {
                return Err(ErrorCode::BadRequest);
            };
            if parts.next().is_some() || !valid_app_id(app_id) {
                return Err(ErrorCode::BadRequest);
            }
            Ok(TopCtlCommand::Disallow(app_id.to_string()))
        }
        "taint" => match parts.next() {
            None | Some("on") if parts.next().is_none() => Ok(TopCtlCommand::Taint),
            Some("off") => Err(ErrorCode::NoAccess),
            _ => Err(ErrorCode::BadRequest),
        },
        // Authority-widening operations cannot be self-granted through `/mnt/desktop/ctl`.
        "allow" | "resume" | "approve-yield" | "approve_yield" | "overlay" => {
            Err(ErrorCode::NoAccess)
        }
        _ => Err(ErrorCode::BadRequest),
    }
}

/// Per-app `/mnt/desktop/apps/<id>/ctl` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppCtlCommand {
    Refresh,
    Focus,
    Cancel,
}

/// Parse a per-app `/mnt/desktop/apps/<id>/ctl` command.
pub fn parse_app_ctl(bytes: &[u8]) -> Result<AppCtlCommand, ErrorCode> {
    let line = parse_single_line_ctl(bytes)?;
    let mut parts = line.split_whitespace();
    match (parts.next(), parts.next()) {
        (Some("refresh"), None) => Ok(AppCtlCommand::Refresh),
        (Some("focus"), None) => Ok(AppCtlCommand::Focus),
        (Some("cancel"), None) => Ok(AppCtlCommand::Cancel),
        _ => Err(ErrorCode::BadRequest),
    }
}

pub(super) fn window_belongs_to_app(win: &DesktopWindowInfo, app: &DesktopAppRecord) -> bool {
    let app_key = normalize_app_key(&app.id);
    normalize_app_key(&win.app_id) == app_key
        || app
            .bundle_id
            .as_deref()
            .zip(win.bundle_id.as_deref())
            .is_some_and(|(a, b)| normalize_app_key(a) == normalize_app_key(b))
}

pub(super) fn is_elevated_system_auth_window(win: &DesktopWindowInfo) -> bool {
    const AUTH_AGENTS: &[&str] = &[
        "securityagent",
        "com.apple.securityagent",
        "localauthenticationuiagent",
        "com.apple.localauthenticationuiagent",
        "coreservicesuiagent",
        "com.apple.coreservicesuiagent",
        "coreauthentication",
        "com.apple.coreauthentication",
    ];
    [
        normalize_app_key(&win.app_id),
        win.bundle_id
            .as_deref()
            .map(normalize_app_key)
            .unwrap_or_default(),
        normalize_app_key(&win.app_name),
    ]
    .iter()
    .any(|c| {
        !c.is_empty()
            && AUTH_AGENTS
                .iter()
                .any(|pat| c == pat || c.starts_with("com.apple.securityagent"))
    })
}

pub(super) fn validate_target_window_id(
    windows: &[DesktopWindowInfo],
    app: &DesktopAppRecord,
    wanted_window_id: u64,
) -> Result<(), (ErrorCode, String)> {
    let exists = windows.iter().any(|win| {
        win.visible && win.window_id == wanted_window_id && window_belongs_to_app(win, app)
    });
    if !exists {
        return Err((
            ErrorCode::NoAccess,
            format!(
                "target window_id `{wanted_window_id}` is not a visible window of allowlisted app `{}`",
                app.id
            ),
        ));
    }
    Ok(())
}

pub(super) fn check_target_window_sensitivity_in(
    windows: &[DesktopWindowInfo],
    app: &DesktopAppRecord,
) -> Option<SensitiveSurfaceMatch> {
    for win in windows {
        if !window_belongs_to_app(win, app) || (!win.focused && !win.visible) {
            continue;
        }
        if let Some(matched) = classify_sensitive_window(&win.title) {
            return Some(matched);
        }
    }
    None
}

pub(super) fn check_visible_window_sensitivity_in(
    windows: &[DesktopWindowInfo],
    app: &DesktopAppRecord,
) -> Option<SensitiveSurfaceMatch> {
    if let Some(matched) = check_target_window_sensitivity_in(windows, app) {
        return Some(matched);
    }
    for win in windows.iter().filter(|w| w.visible) {
        if let Some(sensitive) =
            classify_sensitive_app(&win.app_id, win.bundle_id.as_deref(), &win.app_name)
            && sensitive.kind.gates_snapshot()
        {
            return Some(sensitive);
        }
        if let Some(matched) = classify_sensitive_window(&win.title) {
            return Some(matched);
        }
    }
    None
}
