//! Minimal AlanOS Login Greeter & Wayland `ext-session-lock-v1` Lock Screen (`ADR-0076`).
//!
//! Deliberately isolated from `alan-gui`'s desktop `Store`, `Host Store`, `alan host serve`,
//! `Board`, and `sys-surface-bridge.sock` so it runs cleanly under an unprivileged `greeter` UID
//! (`--mode greeter` speaking `$GREETD_SOCK`) and as a dedicated screen locker (`--mode lock`
//! speaking Wayland `ext-session-lock-v1` + `unix_chkpwd`).

pub mod auth;
pub mod greetd;
#[cfg(target_os = "linux")]
pub mod lock_linux;
pub mod lock_render;
pub mod state;
pub mod ui;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::process::ExitCode;

pub use ui::GreeterApp;

/// Unified dark backdrop color (`#0c0e11`) shared across Plymouth, `alan-comp`, `alan-greeter`,
/// and `Board` so boot -> greeter -> desktop -> lock transitions never flash.
pub const GREETER_BACKDROP_RGB: u32 = 0x0c0e11;

/// Canonical Wayland/NSH application identifier for `alan-greeter`.
pub const GREETER_APP_ID: &str = "systems.thinksmart.alan.greeter";

/// Default AlanOS desktop session launcher invoked by `greetd` `start_session`.
pub const DEFAULT_SESSION_LAUNCHER: &str = "/usr/libexec/alan-os/start-session.sh";

/// Operating mode selected via `--mode <greeter|lock>`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GreeterMode {
    /// Fullscreen `greetd` login surface (NSH).
    #[default]
    Greeter,
    /// Multi-output Wayland `ext-session-lock-v1` lock screen.
    Lock,
}

impl GreeterMode {
    /// Parse canonical CLI mode string.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "greeter" => Some(Self::Greeter),
            "lock" => Some(Self::Lock),
            _ => None,
        }
    }

    /// Canonical CLI representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Greeter => "greeter",
            Self::Lock => "lock",
        }
    }
}

/// Target Wayland compositor launched by the session script (`alan-comp` default, `niri` fallback).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CompositorChoice {
    /// Primary AlanOS Smithay compositor (`ADR-0076` Step 3–4).
    #[default]
    AlanComp,
    /// Discreet fallback compositor (`niri`, Step 2 compatibility).
    Niri,
}

impl CompositorChoice {
    /// Parse canonical compositor CLI value.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "alan-comp" => Some(Self::AlanComp),
            "niri" => Some(Self::Niri),
            _ => None,
        }
    }

    /// Canonical CLI / environment representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AlanComp => "alan-comp",
            Self::Niri => "niri",
        }
    }

    /// Short human-readable label for the discreet greeter session toggle.
    pub const fn label(self) -> &'static str {
        match self {
            Self::AlanComp => "AlanOS (alan-comp)",
            Self::Niri => "Fallback (niri)",
        }
    }

    /// Toggle between primary `alan-comp` and fallback `niri`.
    pub const fn toggled(self) -> Self {
        match self {
            Self::AlanComp => Self::Niri,
            Self::Niri => Self::AlanComp,
        }
    }
}

/// Validated runtime configuration for `alan-greeter`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GreeterConfig {
    pub mode: GreeterMode,
    pub default_compositor: CompositorChoice,
    pub session_launcher: PathBuf,
}

impl Default for GreeterConfig {
    fn default() -> Self {
        Self {
            mode: GreeterMode::Greeter,
            default_compositor: CompositorChoice::AlanComp,
            session_launcher: PathBuf::from(DEFAULT_SESSION_LAUNCHER),
        }
    }
}

impl GreeterConfig {
    /// Build the argv vector passed to `greetd` `start_session` (strict argv, never a shell line;
    /// matches `/usr/libexec/alan-os/start-session.sh <niri|alan-comp>`).
    pub fn session_command(&self, choice: CompositorChoice) -> Vec<String> {
        vec![
            self.session_launcher.to_string_lossy().into_owned(),
            choice.as_str().to_string(),
        ]
    }

    /// Build the explicit environment vector passed to `greetd` `start_session`.
    pub fn session_env(&self, choice: CompositorChoice) -> Vec<String> {
        vec![format!("ALAN_OS_COMPOSITOR={}", choice.as_str())]
    }
}

/// Parsed CLI dispatch action for `alan-greeter`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    Run(GreeterConfig),
    Help,
    Version,
}

/// Format concise CLI usage help for `alan-greeter`.
pub fn format_help() -> String {
    format!(
        "Usage: alan-greeter [OPTIONS]\n\
         \n\
         AlanOS login greeter (greetd) and Wayland ext-session-lock-v1 lock screen.\n\
         \n\
         Options:\n\
         \x20 --mode <greeter|lock>                 Operating mode (default: greeter)\n\
         \x20 --default-compositor <alan-comp|niri> Default session compositor (default: alan-comp)\n\
         \x20 --session-launcher <abs-path>         Absolute session launcher path\n\
         \x20                                       (default: {DEFAULT_SESSION_LAUNCHER})\n\
         \x20 -h, --help                            Print this help message\n\
         \x20 -V, --version                         Print version information"
    )
}

/// Format version banner for `alan-greeter`.
pub fn format_version() -> String {
    format!("alan-greeter {}", env!("CARGO_PKG_VERSION"))
}

fn validate_session_launcher(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err("--session-launcher must not be empty".to_string());
    }
    if !raw.starts_with('/') {
        return Err(format!(
            "--session-launcher must be an absolute path starting with '/', got '{raw}'"
        ));
    }
    if raw.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f) {
        return Err("--session-launcher must not contain control or NUL characters".to_string());
    }
    Ok(PathBuf::from(raw))
}

/// Parse `alan-greeter` CLI arguments fail-closed with zero external parser dependencies.
pub fn parse_cli_args<I, S>(args: I) -> Result<CliAction, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut cfg = GreeterConfig::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let flag = arg.as_ref();
        match flag {
            "-h" | "--help" => return Ok(CliAction::Help),
            "-V" | "--version" => return Ok(CliAction::Version),
            "--mode" => {
                let raw = iter.next().ok_or_else(|| {
                    "missing value for --mode (expected greeter|lock)".to_string()
                })?;
                cfg.mode = GreeterMode::parse(raw.as_ref()).ok_or_else(|| {
                    format!(
                        "invalid --mode '{}' (expected greeter or lock)",
                        raw.as_ref()
                    )
                })?;
            }
            "--default-compositor" => {
                let raw = iter.next().ok_or_else(|| {
                    "missing value for --default-compositor (expected alan-comp|niri)".to_string()
                })?;
                cfg.default_compositor =
                    CompositorChoice::parse(raw.as_ref()).ok_or_else(|| {
                        format!(
                            "invalid --default-compositor '{}' (expected alan-comp or niri)",
                            raw.as_ref()
                        )
                    })?;
            }
            "--session-launcher" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "missing value for --session-launcher".to_string())?;
                cfg.session_launcher = validate_session_launcher(raw.as_ref())?;
            }
            other => {
                return Err(format!("unknown argument '{other}' (try --help)"));
            }
        }
    }
    Ok(CliAction::Run(cfg))
}

/// Run the NSH fullscreen greeter surface (`--mode greeter`).
pub fn run_greeter_ui(config: GreeterConfig) -> ExitCode {
    ui::launch_greeter(config)
}

/// Run the Wayland `ext-session-lock-v1` lock screen (`--mode lock`).
#[cfg(target_os = "linux")]
pub fn run_lock_screen(config: GreeterConfig) -> ExitCode {
    match lock_linux::run_lock_screen(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(%err, "alan-greeter lock screen failed");
            ExitCode::FAILURE
        }
    }
}

/// Non-Linux fail-closed stub for `--mode lock`.
#[cfg(not(target_os = "linux"))]
pub fn run_lock_screen(_config: GreeterConfig) -> ExitCode {
    tracing::error!("alan-greeter --mode lock requires Linux Wayland ext-session-lock-v1");
    ExitCode::FAILURE
}
