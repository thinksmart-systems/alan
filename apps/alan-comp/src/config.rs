//! Layered TOML configuration loader and non-removable AlanOS keybinding table for `alan-comp`.
//!
//! Enforces the shared `/etc/alan-os/alan-comp.toml` and `~/.config/alan-os/alan-comp.toml`
//! contract with strict `#[serde(deny_unknown_fields)]`, bounded ranges, and symlink-safe file
//! reads.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

/// Canonical system-wide AlanOS compositor configuration path.
pub const DEFAULT_SYSTEM_CONFIG_PATH: &str = "/etc/alan-os/alan-comp.toml";

/// User override path relative to `$XDG_CONFIG_HOME` (or `$HOME/.config`).
pub const USER_CONFIG_REL_PATH: &str = "alan-os/alan-comp.toml";

/// Supported `alan-comp.toml` schema version.
pub const SCHEMA_VERSION: u32 = 1;

/// Maximum permitted configuration file size (`64 KiB`).
const MAX_CONFIG_BYTES: u64 = 64 * 1024;

/// Maximum argument count in `keybindings.spawn_terminal`.
const MAX_SPAWN_ARGS: usize = 64;

/// Maximum byte length of any single argument in `keybindings.spawn_terminal`.
const MAX_SPAWN_ARG_BYTES: usize = 4096;

/// Canonical `alan-comp.toml` configuration matching `/etc/alan-os/alan-comp.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlanCompConfig {
    /// Configuration schema version (must equal `1`).
    pub schema_version: u32,
    /// Continuous horizontal tiling layout settings.
    #[serde(default)]
    pub layout: LayoutConfig,
    /// Keyboard repeat and input settings.
    #[serde(default)]
    pub input: InputConfig,
    /// Configurable keybinding actions (non-removable AlanOS bindings are enforced separately).
    #[serde(default)]
    pub keybindings: KeybindingsConfig,
}

impl Default for AlanCompConfig {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            layout: LayoutConfig::default(),
            input: InputConfig::default(),
            keybindings: KeybindingsConfig::default(),
        }
    }
}

/// Layout configuration section (`[layout]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayoutConfig {
    /// Default proportional column width (`0.1..=1.0`).
    #[serde(default = "default_column_width")]
    pub default_column_width: f32,
    /// Gap in logical pixels between adjacent columns and viewport edges (`0..=128`).
    #[serde(default = "default_gap_px")]
    pub gap_px: u32,
    /// Whether pointer hover automatically shifts focus.
    #[serde(default)]
    pub focus_follows_mouse: bool,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            default_column_width: default_column_width(),
            gap_px: default_gap_px(),
            focus_follows_mouse: false,
        }
    }
}

/// Input configuration section (`[input]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputConfig {
    /// Key repeat delay in milliseconds (`50..=2000`).
    #[serde(default = "default_repeat_delay_ms")]
    pub repeat_delay_ms: u32,
    /// Key repeat rate in repeats per second (`1..=120`).
    #[serde(default = "default_repeat_rate")]
    pub repeat_rate: u32,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            repeat_delay_ms: default_repeat_delay_ms(),
            repeat_rate: default_repeat_rate(),
        }
    }
}

/// Keybindings configuration section (`[keybindings]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeybindingsConfig {
    /// Argv executed for `Super+Return` (`SpawnTerminal`), e.g. `["foot"]`.
    #[serde(default = "default_spawn_terminal")]
    pub spawn_terminal: Vec<String>,
}

impl Default for KeybindingsConfig {
    fn default() -> Self {
        Self {
            spawn_terminal: default_spawn_terminal(),
        }
    }
}

const fn default_column_width() -> f32 {
    0.5
}

const fn default_gap_px() -> u32 {
    8
}

const fn default_repeat_delay_ms() -> u32 {
    250
}

const fn default_repeat_rate() -> u32 {
    30
}

fn default_spawn_terminal() -> Vec<String> {
    vec!["foot".to_string()]
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AlanCompConfigPatch {
    schema_version: u32,
    layout: Option<LayoutConfigPatch>,
    input: Option<InputConfigPatch>,
    keybindings: Option<KeybindingsConfigPatch>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LayoutConfigPatch {
    default_column_width: Option<f32>,
    gap_px: Option<u32>,
    focus_follows_mouse: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InputConfigPatch {
    repeat_delay_ms: Option<u32>,
    repeat_rate: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeybindingsConfigPatch {
    spawn_terminal: Option<Vec<String>>,
}

impl AlanCompConfig {
    /// Render the canonical default `alan-comp.toml` matching `/etc/alan-os/alan-comp.toml`.
    pub fn default_toml() -> &'static str {
        concat!(
            "schema_version = 1\n",
            "\n",
            "[layout]\n",
            "default_column_width = 0.5\n",
            "gap_px = 8\n",
            "focus_follows_mouse = false\n",
            "\n",
            "[input]\n",
            "repeat_delay_ms = 250\n",
            "repeat_rate = 30\n",
            "\n",
            "[keybindings]\n",
            "spawn_terminal = [\"foot\"]\n",
        )
    }

    /// Parse and validate a complete TOML configuration document.
    pub fn from_toml_str(raw: &str) -> Result<Self> {
        let cfg: Self = toml::from_str(raw).context("parse alan-comp TOML configuration")?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Validate all configuration invariants fail-closed.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == SCHEMA_VERSION,
            "unsupported alan-comp config schema_version {} (expected {SCHEMA_VERSION})",
            self.schema_version
        );
        ensure!(
            self.layout.default_column_width.is_finite()
                && (0.1..=1.0).contains(&self.layout.default_column_width),
            "layout.default_column_width must be finite and within 0.1..=1.0 (got {})",
            self.layout.default_column_width
        );
        ensure!(
            self.layout.gap_px <= 128,
            "layout.gap_px must be <= 128 (got {})",
            self.layout.gap_px
        );
        ensure!(
            (50..=2000).contains(&self.input.repeat_delay_ms),
            "input.repeat_delay_ms must be within 50..=2000 (got {})",
            self.input.repeat_delay_ms
        );
        ensure!(
            (1..=120).contains(&self.input.repeat_rate),
            "input.repeat_rate must be within 1..=120 (got {})",
            self.input.repeat_rate
        );
        ensure!(
            !self.keybindings.spawn_terminal.is_empty(),
            "keybindings.spawn_terminal must contain at least one program argument"
        );
        ensure!(
            self.keybindings.spawn_terminal.len() <= MAX_SPAWN_ARGS,
            "keybindings.spawn_terminal exceeds maximum argument count ({MAX_SPAWN_ARGS})"
        );
        let program = &self.keybindings.spawn_terminal[0];
        ensure!(
            !program.trim().is_empty(),
            "keybindings.spawn_terminal[0] must not be empty or whitespace"
        );
        for (idx, arg) in self.keybindings.spawn_terminal.iter().enumerate() {
            ensure!(
                arg.len() <= MAX_SPAWN_ARG_BYTES,
                "keybindings.spawn_terminal[{idx}] exceeds {MAX_SPAWN_ARG_BYTES} bytes"
            );
            ensure!(
                !arg.contains('\0') && !arg.chars().any(char::is_control),
                "keybindings.spawn_terminal[{idx}] contains forbidden NUL or control character"
            );
        }
        Ok(())
    }

    /// Load configuration from an explicit `--config` path, or from the layered system/user
    /// defaults (`/etc/alan-os/alan-comp.toml` overlaid with `~/.config/alan-os/alan-comp.toml`).
    pub fn load(explicit: Option<&Path>) -> Result<Self> {
        if let Some(path) = explicit {
            let raw = read_regular_config_file(path)?;
            return Self::from_toml_str(&raw)
                .with_context(|| format!("invalid configuration in {}", path.display()));
        }
        let user_path = resolve_user_config_path();
        Self::load_layered(Path::new(DEFAULT_SYSTEM_CONFIG_PATH), user_path.as_deref())
    }

    /// Load optional `system_path` and overlay optional `user_path` with symlink-safe reads.
    ///
    /// Missing files fall back to defaults; present files (including broken symlinks or malformed
    /// TOML) fail closed.
    pub fn load_layered(system_path: &Path, user_path: Option<&Path>) -> Result<Self> {
        let mut config = match read_optional_regular_config_file(system_path)? {
            Some(raw) => Self::from_toml_str(&raw)
                .with_context(|| format!("invalid system config {}", system_path.display()))?,
            None => Self::default(),
        };

        if let Some(path) = user_path
            && let Some(raw) = read_optional_regular_config_file(path)?
        {
            let patch: AlanCompConfigPatch = toml::from_str(&raw)
                .with_context(|| format!("parse user override config {}", path.display()))?;
            ensure!(
                patch.schema_version == SCHEMA_VERSION,
                "unsupported user config schema_version {} in {} (expected {SCHEMA_VERSION})",
                patch.schema_version,
                path.display()
            );
            config.apply_patch(patch);
            config
                .validate()
                .with_context(|| format!("invalid merged config after {}", path.display()))?;
        }
        Ok(config)
    }

    fn apply_patch(&mut self, patch: AlanCompConfigPatch) {
        if let Some(layout) = patch.layout {
            if let Some(width) = layout.default_column_width {
                self.layout.default_column_width = width;
            }
            if let Some(gap) = layout.gap_px {
                self.layout.gap_px = gap;
            }
            if let Some(ffm) = layout.focus_follows_mouse {
                self.layout.focus_follows_mouse = ffm;
            }
        }
        if let Some(input) = patch.input {
            if let Some(delay) = input.repeat_delay_ms {
                self.input.repeat_delay_ms = delay;
            }
            if let Some(rate) = input.repeat_rate {
                self.input.repeat_rate = rate;
            }
        }
        if let Some(kb) = patch.keybindings
            && let Some(spawn) = kb.spawn_terminal
        {
            self.keybindings.spawn_terminal = spawn;
        }
    }
}

fn resolve_user_config_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join(USER_CONFIG_REL_PATH));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| {
            PathBuf::from(home)
                .join(".config")
                .join(USER_CONFIG_REL_PATH)
        })
}

fn read_optional_regular_config_file(path: &Path) -> Result<Option<String>> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => read_regular_config_file(path).map(Some),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("inspect config path {}", path.display())),
    }
}

/// Read a regular, non-symlink configuration file up to [`MAX_CONFIG_BYTES`].
fn read_regular_config_file(path: &Path) -> Result<String> {
    let meta = std::fs::symlink_metadata(path)
        .with_context(|| format!("stat config file {}", path.display()))?;
    if meta.file_type().is_symlink() {
        bail!("refusing to load symlinked config file {}", path.display());
    }
    if !meta.file_type().is_file() {
        bail!(
            "refusing to load non-regular config file {}",
            path.display()
        );
    }

    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .open(path)
        .with_context(|| format!("open config file {}", path.display()))?;
    let opened_meta = file
        .metadata()
        .with_context(|| format!("stat opened config file {}", path.display()))?;
    if !opened_meta.file_type().is_file() {
        bail!(
            "refusing to read non-regular config file {}",
            path.display()
        );
    }

    let mut buf = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut buf)
        .with_context(|| format!("read config file {}", path.display()))?;
    ensure!(
        (buf.len() as u64) <= MAX_CONFIG_BYTES,
        "config file {} exceeds maximum size ({MAX_CONFIG_BYTES} bytes)",
        path.display()
    );
    String::from_utf8(buf)
        .with_context(|| format!("config file {} is not valid UTF-8", path.display()))
}

// ---------------------------------------------------------------------------
// Built-in non-removable AlanOS keybindings
// ---------------------------------------------------------------------------

/// Modifier keys for built-in AlanOS compositor keybindings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct KeyModifiers {
    /// Super / Logo / Mod4 modifier.
    pub super_key: bool,
    /// Shift modifier.
    pub shift: bool,
    /// Control modifier.
    pub ctrl: bool,
    /// Alt / Mod1 modifier.
    pub alt: bool,
}

/// Key combination identifying a built-in compositor binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyCombo {
    /// Required modifier state.
    pub modifiers: KeyModifiers,
    /// Canonical XKB keysym name (e.g. `"Return"`, `"Q"`, `"Escape"`).
    pub key: &'static str,
}

/// Built-in AlanOS compositor actions mirroring `niri/config.kdl` plus emergency revoke.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyAction {
    /// Launch the configured standalone POSIX/VT terminal (`Super+Return`).
    SpawnTerminal,
    /// Close the currently focused window (`Super+Q`).
    CloseFocused,
    /// Move focus to the previous horizontal column (`Super+H`).
    FocusColumnPrev,
    /// Move focus to the next horizontal column (`Super+L`).
    FocusColumnNext,
    /// Toggle maximize on the focused column (`Super+F`).
    MaximizeFocused,
    /// Hard non-removable emergency revocation of all active leases and overlays (`Super+Shift+Esc`).
    EmergencyRevokeAll,
}

/// One entry in [`BUILTIN_KEYBINDINGS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinKeybinding {
    /// Triggering key combination.
    pub combo: KeyCombo,
    /// Action dispatched by the compositor.
    pub action: KeyAction,
    /// Whether user configuration is forbidden from removing or shadowing this binding.
    pub non_removable: bool,
}

/// Built-in non-removable AlanOS compositor keybinding table matching `niri/config.kdl`.
pub const BUILTIN_KEYBINDINGS: [BuiltinKeybinding; 6] = [
    BuiltinKeybinding {
        combo: KeyCombo {
            modifiers: KeyModifiers {
                super_key: true,
                shift: false,
                ctrl: false,
                alt: false,
            },
            key: "Return",
        },
        action: KeyAction::SpawnTerminal,
        non_removable: true,
    },
    BuiltinKeybinding {
        combo: KeyCombo {
            modifiers: KeyModifiers {
                super_key: true,
                shift: false,
                ctrl: false,
                alt: false,
            },
            key: "Q",
        },
        action: KeyAction::CloseFocused,
        non_removable: true,
    },
    BuiltinKeybinding {
        combo: KeyCombo {
            modifiers: KeyModifiers {
                super_key: true,
                shift: false,
                ctrl: false,
                alt: false,
            },
            key: "H",
        },
        action: KeyAction::FocusColumnPrev,
        non_removable: true,
    },
    BuiltinKeybinding {
        combo: KeyCombo {
            modifiers: KeyModifiers {
                super_key: true,
                shift: false,
                ctrl: false,
                alt: false,
            },
            key: "L",
        },
        action: KeyAction::FocusColumnNext,
        non_removable: true,
    },
    BuiltinKeybinding {
        combo: KeyCombo {
            modifiers: KeyModifiers {
                super_key: true,
                shift: false,
                ctrl: false,
                alt: false,
            },
            key: "F",
        },
        action: KeyAction::MaximizeFocused,
        non_removable: true,
    },
    BuiltinKeybinding {
        combo: KeyCombo {
            modifiers: KeyModifiers {
                super_key: true,
                shift: true,
                ctrl: false,
                alt: false,
            },
            key: "Escape",
        },
        action: KeyAction::EmergencyRevokeAll,
        non_removable: true,
    },
];

/// Look up a built-in non-removable AlanOS keybinding by modifiers and key name.
pub fn lookup_builtin_keybinding(modifiers: KeyModifiers, key: &str) -> Option<KeyAction> {
    let normalized = if key.eq_ignore_ascii_case("esc") {
        "Escape"
    } else {
        key
    };
    BUILTIN_KEYBINDINGS.iter().find_map(|binding| {
        if binding.combo.modifiers == modifiers
            && binding.combo.key.eq_ignore_ascii_case(normalized)
        {
            Some(binding.action)
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_toml_matches_shared_contract_and_round_trips() {
        let parsed = AlanCompConfig::from_toml_str(AlanCompConfig::default_toml())
            .unwrap_or_else(|e| panic!("default toml must parse: {e}"));
        assert_eq!(parsed, AlanCompConfig::default());
        assert_eq!(parsed.schema_version, 1);
        assert!((parsed.layout.default_column_width - 0.5).abs() < f32::EPSILON);
        assert_eq!(parsed.layout.gap_px, 8);
        assert!(!parsed.layout.focus_follows_mouse);
        assert_eq!(parsed.input.repeat_delay_ms, 250);
        assert_eq!(parsed.input.repeat_rate, 30);
        assert_eq!(parsed.keybindings.spawn_terminal, vec!["foot"]);
    }

    #[test]
    fn rejects_unknown_fields_and_invalid_ranges() {
        let unknown_field = format!("{}\nextra_field = true\n", AlanCompConfig::default_toml());
        assert!(AlanCompConfig::from_toml_str(&unknown_field).is_err());

        for bad in [
            "schema_version = 2\n",
            "schema_version = 1\n[layout]\ndefault_column_width = 0.05\n",
            "schema_version = 1\n[layout]\ndefault_column_width = 1.2\n",
            "schema_version = 1\n[layout]\ngap_px = 129\n",
            "schema_version = 1\n[input]\nrepeat_delay_ms = 49\n",
            "schema_version = 1\n[input]\nrepeat_delay_ms = 2001\n",
            "schema_version = 1\n[input]\nrepeat_rate = 0\n",
            "schema_version = 1\n[input]\nrepeat_rate = 121\n",
            "schema_version = 1\n[keybindings]\nspawn_terminal = []\n",
            "schema_version = 1\n[keybindings]\nspawn_terminal = [\"   \"]\n",
            "schema_version = 1\n[keybindings]\nspawn_terminal = [\"foot\", \"bad\\u0007arg\"]\n",
            "schema_version = 1\n[keybindings]\nspawn_terminal = [\"foot\\nrm\"]\n",
        ] {
            assert!(
                AlanCompConfig::from_toml_str(bad).is_err(),
                "expected config rejection for:\n{bad}"
            );
        }
    }

    #[test]
    fn layered_loader_merges_partial_user_override_and_rejects_missing_explicit_config() {
        let temp = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let sys_path = temp.path().join("system.toml");
        let user_path = temp.path().join("user.toml");

        // Missing optional system/user files fall back cleanly to defaults.
        let fallback = AlanCompConfig::load_layered(&sys_path, Some(&user_path))
            .unwrap_or_else(|e| panic!("missing layered defaults: {e}"));
        assert_eq!(fallback, AlanCompConfig::default());

        // Explicit missing --config must fail closed.
        assert!(AlanCompConfig::load(Some(&sys_path)).is_err());

        std::fs::write(
            &sys_path,
            "schema_version = 1\n[layout]\ndefault_column_width = 0.6\ngap_px = 12\n",
        )
        .unwrap_or_else(|e| panic!("write system: {e}"));
        std::fs::write(
            &user_path,
            "schema_version = 1\n[layout]\ngap_px = 16\nfocus_follows_mouse = true\n[keybindings]\nspawn_terminal = [\"foot\", \"-e\", \"zsh\"]\n",
        )
        .unwrap_or_else(|e| panic!("write user: {e}"));

        let merged = AlanCompConfig::load_layered(&sys_path, Some(&user_path))
            .unwrap_or_else(|e| panic!("merge layered: {e}"));
        assert!((merged.layout.default_column_width - 0.6).abs() < f32::EPSILON);
        assert_eq!(merged.layout.gap_px, 16);
        assert!(merged.layout.focus_follows_mouse);
        assert_eq!(merged.input.repeat_delay_ms, 250);
        assert_eq!(merged.keybindings.spawn_terminal, vec!["foot", "-e", "zsh"]);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_and_broken_symlink_config_files() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let real = temp.path().join("real.toml");
        let link = temp.path().join("link.toml");
        let broken = temp.path().join("broken.toml");
        std::fs::write(&real, AlanCompConfig::default_toml())
            .unwrap_or_else(|e| panic!("write real: {e}"));
        symlink(&real, &link).unwrap_or_else(|e| panic!("symlink real: {e}"));
        symlink(temp.path().join("nonexistent.toml"), &broken)
            .unwrap_or_else(|e| panic!("symlink broken: {e}"));

        assert!(AlanCompConfig::load(Some(&link)).is_err());
        assert!(AlanCompConfig::load_layered(&link, None).is_err());
        assert!(AlanCompConfig::load_layered(&real, Some(&link)).is_err());
        assert!(AlanCompConfig::load_layered(&broken, None).is_err());
        assert!(AlanCompConfig::load_layered(&real, Some(&broken)).is_err());
    }

    #[test]
    fn builtin_keybindings_cover_navigation_and_emergency_revoke() {
        let super_only = KeyModifiers {
            super_key: true,
            ..KeyModifiers::default()
        };
        let super_shift = KeyModifiers {
            super_key: true,
            shift: true,
            ..KeyModifiers::default()
        };
        assert_eq!(
            lookup_builtin_keybinding(super_only, "Return"),
            Some(KeyAction::SpawnTerminal)
        );
        assert_eq!(
            lookup_builtin_keybinding(super_only, "q"),
            Some(KeyAction::CloseFocused)
        );
        assert_eq!(
            lookup_builtin_keybinding(super_only, "h"),
            Some(KeyAction::FocusColumnPrev)
        );
        assert_eq!(
            lookup_builtin_keybinding(super_only, "l"),
            Some(KeyAction::FocusColumnNext)
        );
        assert_eq!(
            lookup_builtin_keybinding(super_only, "f"),
            Some(KeyAction::MaximizeFocused)
        );
        assert_eq!(
            lookup_builtin_keybinding(super_shift, "Esc"),
            Some(KeyAction::EmergencyRevokeAll)
        );
        assert_eq!(
            lookup_builtin_keybinding(super_shift, "Escape"),
            Some(KeyAction::EmergencyRevokeAll)
        );
        assert!(BUILTIN_KEYBINDINGS.iter().all(|b| b.non_removable));
    }
}
