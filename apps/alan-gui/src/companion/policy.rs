//! Pure validation, formatting, and prohibited-surface policy helpers for Primary-Mac
//! Owner Companion mode (`ADR-0073` §2 & §3).

use nsh_core::desktop::Shortcut;
use nsh_core::platform::Os;

use crate::platform_chrome::PlatformChrome;

use super::TAKEOVER_SHORTCUT_SPEC;

pub(crate) fn takeover_shortcut_display() -> String {
    let mac = PlatformChrome::current().macos_shortcuts;
    let os = if mac { Os::MacOs } else { Os::Linux };
    Shortcut::parse(TAKEOVER_SHORTCUT_SPEC, mac)
        .map(|sc| sc.label_for(os))
        .unwrap_or_else(|_| {
            if mac {
                "⌃⌥⇧⎋".to_string()
            } else {
                "Ctrl+Alt+Shift+Esc".to_string()
            }
        })
}

/// Compute `(to_disallow, to_allow)` reconciling what the bridge acknowledged in `CompanionReady`
/// against the user's latest allowlist edits made while Tier 2 activation was in flight.
pub(super) fn reconcile_allowlist_delta(
    acknowledged: &[String],
    desired: &[String],
) -> (Vec<String>, Vec<String>) {
    let to_disallow = acknowledged
        .iter()
        .filter(|ack| !desired.iter().any(|d| d.eq_ignore_ascii_case(ack)))
        .cloned()
        .collect();
    let to_allow = desired
        .iter()
        .filter(|d| !acknowledged.iter().any(|ack| ack.eq_ignore_ascii_case(d)))
        .cloned()
        .collect();
    (to_disallow, to_allow)
}

pub(super) fn now_unix_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub(super) fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

pub(super) fn current_device_label() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if PlatformChrome::current().macos_shortcuts {
                "Primary Mac".to_string()
            } else {
                "Alan Desktop".to_string()
            }
        })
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

/// Format an idle timeout preset duration (`5 min`, `15 min`, `30 min`, `1 hr`).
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

pub(super) fn is_known_nsh_app(app_id: &str, bundle_id: Option<&str>) -> bool {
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
