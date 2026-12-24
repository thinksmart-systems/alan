//! Single source of truth for platform-specific window chrome, keyboard shortcuts,
//! and OS capability copy.
//!
//! Parameterized via [`PlatformChrome`] so both macOS and Linux/Omarchy behavior
//! are unit-tested on every host OS without scattering `#[cfg]` branches.

/// Platform presentation and capability configuration for `alan-gui`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PlatformChrome {
    /// Minimum leading inset reserved for OS window controls (macOS traffic lights = 76px;
    /// Linux / Omarchy tiling = 0px).
    pub(crate) leading_inset: f32,
    /// Horizontal edge padding when no OS window controls occupy that side of the top bar.
    pub(crate) trailing_inset: f32,
    /// Top system bar height in logical points.
    pub(crate) bar_height: f32,
    /// Clearance between OS window controls and adjacent top-bar items.
    pub(crate) control_gap: f32,
    /// Whether macOS glyph shortcuts (`⌘K`, `⌥[`, `⇧⌘N`) are rendered instead of
    /// `Ctrl+K` / `Alt+[` / `Ctrl+Shift+N`.
    pub(crate) macos_shortcuts: bool,
    /// Whether macOS-only NFS namespace reification (`alan ns reify`) is supported.
    pub(crate) supports_namespace_reify: bool,
    /// Whether closing the last window keeps the process alive in the Dock/menu bar.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "platform capability flag verified across macOS and Linux presets"
        )
    )]
    pub(crate) keep_alive_on_close: bool,
    /// Whether automatic `.app` bundle relaunch after an update is supported.
    pub(crate) supports_app_bundle_relaunch: bool,
    /// User-facing application display name (`"Alan.app"` on macOS, `"Alan"` on Linux).
    pub(crate) app_label: &'static str,
    /// User-facing host device noun (`"Mac"` on macOS, `"machine"` on Linux).
    pub(crate) device_label: &'static str,
    /// User-facing file manager name (`"Finder"` on macOS, `"File Manager"` on Linux).
    pub(crate) file_manager: &'static str,
    /// Fallback CLI installation hint when `alan` cannot be resolved.
    pub(crate) cli_install_hint: &'static str,
}

impl PlatformChrome {
    /// macOS desktop chrome (traffic lights on leading edge, `⌘`/`⌥`/`⇧` glyphs, Finder NFS reify).
    #[cfg_attr(
        not(any(target_os = "macos", test)),
        allow(
            dead_code,
            reason = "cross-platform preset tested on all targets and selected on macOS"
        )
    )]
    pub(crate) const fn macos() -> Self {
        Self {
            leading_inset: 76.0,
            trailing_inset: 14.0,
            bar_height: crate::BAR,
            control_gap: 6.0,
            macos_shortcuts: true,
            supports_namespace_reify: true,
            keep_alive_on_close: true,
            supports_app_bundle_relaunch: true,
            app_label: "Alan.app",
            device_label: "Mac",
            file_manager: "Finder",
            cli_install_hint: "Not found. Reinstall Alan.app or run scripts/install-app.sh.",
        }
    }

    /// Linux / Omarchy desktop chrome (0px traffic-light inset, symmetric edge padding,
    /// `Ctrl+`/`Alt+`/`Shift+` shortcuts, truthful Linux capabilities).
    #[cfg_attr(
        all(target_os = "macos", not(test)),
        allow(
            dead_code,
            reason = "cross-platform preset tested on all targets and selected on Linux"
        )
    )]
    pub(crate) const fn linux() -> Self {
        Self {
            leading_inset: 0.0,
            trailing_inset: 14.0,
            bar_height: crate::BAR,
            control_gap: 6.0,
            macos_shortcuts: false,
            supports_namespace_reify: false,
            keep_alive_on_close: false,
            supports_app_bundle_relaunch: false,
            app_label: "Alan",
            device_label: "machine",
            file_manager: "File Manager",
            cli_install_hint: "Not found. Install `alan` on PATH or set ALAN_BIN.",
        }
    }

    /// Active platform chrome for the current compile target.
    pub(crate) const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::macos()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::linux()
        }
    }

    /// Leading top-bar padding given the live OS-reported left title-bar inset.
    ///
    /// - macOS preserves the full traffic-light clearance (`>= 76 + 6 = 82px`).
    /// - Linux / Omarchy (Hyprland, `title_bar_left == 0`) uses symmetric `trailing_inset` (`14px`),
    ///   while still clearing left-side CSD buttons on desktops that report `title_bar_left > 0`.
    pub(crate) fn bar_leading_padding(self, title_bar_left: f32) -> f32 {
        let controls = title_bar_left.max(self.leading_inset);
        if controls > 0.0 {
            controls + self.control_gap
        } else {
            self.trailing_inset
        }
    }

    /// Trailing top-bar padding given the live OS-reported right title-bar inset.
    pub(crate) fn bar_trailing_padding(self, title_bar_right: f32) -> f32 {
        if title_bar_right > 0.0 {
            title_bar_right + self.control_gap
        } else {
            self.trailing_inset
        }
    }

    /// Primary-modifier shortcut (`⌘K` on macOS, `Ctrl+K` on Linux).
    pub(crate) fn mod_key(self, key: &str) -> String {
        if self.macos_shortcuts {
            format!("⌘{key}")
        } else {
            format!("Ctrl+{key}")
        }
    }

    /// Shift + primary-modifier shortcut (`⇧⌘N` on macOS, `Ctrl+Shift+N` on Linux).
    pub(crate) fn shift_mod_key(self, key: &str) -> String {
        if self.macos_shortcuts {
            format!("⇧⌘{key}")
        } else {
            format!("Ctrl+Shift+{key}")
        }
    }

    /// Alt/Option shortcut (`⌥[` on macOS, `Alt+[` on Linux).
    pub(crate) fn alt_key(self, key: &str) -> String {
        if self.macos_shortcuts {
            format!("⌥{key}")
        } else {
            format!("Alt+{key}")
        }
    }

    /// Primary-modifier + Return (`⌘↩` on macOS, `Ctrl+Enter` on Linux).
    pub(crate) const fn mod_return(self) -> &'static str {
        if self.macos_shortcuts {
            "⌘↩"
        } else {
            "Ctrl+Enter"
        }
    }

    /// Shift + Return (`⇧↩` on macOS, `Shift+Enter` on Linux).
    pub(crate) const fn shift_return(self) -> &'static str {
        if self.macos_shortcuts {
            "⇧↩"
        } else {
            "Shift+Enter"
        }
    }

    /// Plain Return key label (`↩` on macOS, `Enter` on Linux).
    pub(crate) const fn return_key(self) -> &'static str {
        if self.macos_shortcuts { "↩" } else { "Enter" }
    }

    /// Primary send button tooltip (`Send  ↩` on macOS, `Send  Enter` on Linux).
    pub(crate) const fn send_label(self) -> &'static str {
        if self.macos_shortcuts {
            "Send  ↩"
        } else {
            "Send  Enter"
        }
    }

    /// Primary shell-command submit tooltip (`Run command  ↩` on macOS, `Run command  Enter` on Linux).
    pub(crate) const fn run_command_label(self) -> &'static str {
        if self.macos_shortcuts {
            "Run command  ↩"
        } else {
            "Run command  Enter"
        }
    }

    /// Format a tooltip label paired with its keyboard shortcut.
    pub(crate) fn hint_with_shortcut(self, label: &str, shortcut: &str) -> String {
        format!("{label}   {shortcut}")
    }

    /// Format a symbolic slash-command shortcut hint (e.g. `"mod+,"`, `"shift+mod+M"`).
    pub(crate) fn format_hint(self, raw: &str) -> String {
        if let Some(key) = raw.strip_prefix("shift+mod+") {
            self.shift_mod_key(key)
        } else if let Some(key) = raw.strip_prefix("mod+") {
            self.mod_key(key)
        } else {
            raw.to_owned()
        }
    }

    /// Label for mounting/unmounting the namespace in the platform file manager.
    pub(crate) fn mount_action_label(self, mounted: bool) -> String {
        if mounted {
            format!("Unmount from {}", self.file_manager)
        } else {
            format!("Mount in {}", self.file_manager)
        }
    }

    /// Subtitle shown when an update has been installed and awaits restart.
    pub(crate) fn restart_to_apply_copy(self, version: &str) -> String {
        format!("v{version} installed — restart {} to apply", self.app_label)
    }

    /// Toast copy shown when automatic relaunch is unavailable.
    pub(crate) const fn manual_relaunch_copy(self) -> &'static str {
        if self.supports_app_bundle_relaunch {
            "Alan.app bundle not found — please relaunch manually."
        } else {
            "Update installed — please relaunch Alan to apply."
        }
    }

    /// Status copy when the bundled external-control skill differs from this release.
    pub(crate) fn skill_outdated_copy(self) -> String {
        format!(
            "Installed skill differs from this {} release. Update to sync.",
            self.app_label
        )
    }

    /// Heading for sharing this host via remote pairing.
    pub(crate) fn remote_share_heading(self) -> String {
        format!("Share this {}", self.device_label)
    }

    /// Helper text when remote reachability is disabled on a running host.
    pub(crate) fn remote_disabled_copy(self) -> String {
        format!(
            "Disabled by default. Turn on to allow paired peers to reach this {}.",
            self.device_label
        )
    }

    /// Helper text describing where to paste a single-use remote pairing token.
    pub(crate) fn remote_pairing_hint(self) -> String {
        format!(
            "Scan on another device or paste this single-use token into `{}` or `alan remote pair --join`.",
            self.app_label
        )
    }
}

#[cfg(test)]
mod tests {
    use super::PlatformChrome;

    #[test]
    fn macos_and_linux_top_bar_insets_match_platform_chrome() {
        let mac = PlatformChrome::macos();
        let linux = PlatformChrome::linux();

        assert!(mac.leading_inset > 0.0);
        assert_eq!(linux.leading_inset, 0.0);
        assert_eq!(mac.bar_height, linux.bar_height);

        // macOS preserves traffic-light clearance even before OS reports title_bar().left.
        assert_eq!(mac.bar_leading_padding(0.0), 82.0);
        assert_eq!(mac.bar_leading_padding(76.0), 82.0);
        assert_eq!(mac.bar_leading_padding(80.0), 86.0);
        assert_eq!(mac.bar_trailing_padding(0.0), 14.0);

        // Linux / Omarchy (Hyprland tiling, no traffic lights): symmetric 14px leading & trailing.
        assert_eq!(linux.bar_leading_padding(0.0), 14.0);
        assert_eq!(linux.bar_trailing_padding(0.0), 14.0);
        assert_eq!(
            linux.bar_leading_padding(0.0),
            linux.bar_trailing_padding(0.0)
        );

        // Linux desktop with CSD buttons still clears reported controls on either edge.
        assert_eq!(linux.bar_leading_padding(64.0), 70.0);
        assert_eq!(linux.bar_trailing_padding(40.0), 46.0);
    }

    #[test]
    fn shortcut_formatting_adapts_between_macos_and_linux() {
        let mac = PlatformChrome::macos();
        let linux = PlatformChrome::linux();

        assert_eq!(mac.mod_key("K"), "⌘K");
        assert_eq!(linux.mod_key("K"), "Ctrl+K");
        assert_eq!(mac.shift_mod_key("M"), "⇧⌘M");
        assert_eq!(linux.shift_mod_key("M"), "Ctrl+Shift+M");
        assert_eq!(mac.alt_key("["), "⌥[");
        assert_eq!(linux.alt_key("["), "Alt+[");
        assert_eq!(mac.mod_return(), "⌘↩");
        assert_eq!(linux.mod_return(), "Ctrl+Enter");
        assert_eq!(mac.shift_return(), "⇧↩");
        assert_eq!(linux.shift_return(), "Shift+Enter");
        assert_eq!(mac.return_key(), "↩");
        assert_eq!(linux.return_key(), "Enter");
        assert_eq!(mac.send_label(), "Send  ↩");
        assert_eq!(linux.send_label(), "Send  Enter");
        assert_eq!(mac.run_command_label(), "Run command  ↩");
        assert_eq!(linux.run_command_label(), "Run command  Enter");
        assert_eq!(mac.format_hint("mod+,"), "⌘,");
        assert_eq!(linux.format_hint("mod+,"), "Ctrl+,");
        assert_eq!(mac.format_hint("shift+mod+C"), "⇧⌘C");
        assert_eq!(linux.format_hint("shift+mod+C"), "Ctrl+Shift+C");
        assert_eq!(linux.format_hint("Esc"), "Esc");
    }

    #[test]
    fn platform_capabilities_and_copy_are_truthful_on_linux() {
        let mac = PlatformChrome::macos();
        let linux = PlatformChrome::linux();

        assert!(mac.supports_namespace_reify);
        assert!(!linux.supports_namespace_reify);
        assert!(mac.keep_alive_on_close);
        assert!(!linux.keep_alive_on_close);
        assert!(mac.supports_app_bundle_relaunch);
        assert!(!linux.supports_app_bundle_relaunch);

        assert_eq!(mac.mount_action_label(false), "Mount in Finder");
        assert_eq!(mac.mount_action_label(true), "Unmount from Finder");
        assert_eq!(linux.mount_action_label(false), "Mount in File Manager");
        assert_eq!(linux.mount_action_label(true), "Unmount from File Manager");

        assert!(mac.restart_to_apply_copy("0.2.0").contains("Alan.app"));
        assert!(!linux.restart_to_apply_copy("0.2.0").contains("Alan.app"));
        assert!(!linux.manual_relaunch_copy().contains("Alan.app"));
        assert!(!linux.cli_install_hint.contains("Alan.app"));
        assert!(mac.skill_outdated_copy().contains("Alan.app"));
        assert!(!linux.skill_outdated_copy().contains("Alan.app"));
        assert_eq!(mac.remote_share_heading(), "Share this Mac");
        assert_eq!(linux.remote_share_heading(), "Share this machine");
        assert!(mac.remote_disabled_copy().contains("this Mac"));
        assert!(linux.remote_disabled_copy().contains("this machine"));
        assert!(mac.remote_pairing_hint().contains("Alan.app"));
        assert!(!linux.remote_pairing_hint().contains("Alan.app"));
    }
}
