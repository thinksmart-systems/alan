//! Flicker-free boot backdrop, Plymouth handover, and `--greeter` child launch helpers (`ADR-0076`).
//!
//! Kept cross-platform (zero Linux-only FFI or `unsafe`) so the backdrop color, argv-only
//! Plymouth handover state machine, and greeter child spec validation run in unit tests on both
//! macOS and Linux.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result, bail};

/// Canonical AlanOS dark backdrop (`#0c0e11`) shared across Plymouth, greeter, lock screen,
/// `alan-comp` renderer clear color, and `Board` `ink::window`.
pub const BACKDROP_CLEAR_RGBA: [f32; 4] = [12.0 / 255.0, 14.0 / 255.0, 17.0 / 255.0, 1.0];

/// Default Plymouth daemon PID file probed before invoking non-fatal handover subcommands.
pub const DEFAULT_PLYMOUTH_PID_PATH: &str = "/run/plymouth/pid";

/// Validated argv-only launch specification for `alan-comp --greeter -- <cmd> [args...]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GreeterLaunchSpec {
    /// Executable path or binary name (never passed through a shell).
    pub program: String,
    /// Trailing argv passed verbatim to `program`.
    pub args: Vec<String>,
}

impl GreeterLaunchSpec {
    /// Construct a [`GreeterLaunchSpec`] from trailing CLI arguments after `--`.
    pub fn from_argv(argv: Vec<String>) -> Result<Self> {
        let mut iter = argv.into_iter();
        let Some(program) = iter.next().filter(|arg| !arg.trim().is_empty()) else {
            bail!(
                "--greeter requires a non-empty command after `--` (e.g. `alan-comp --greeter -- alan-greeter`)"
            );
        };
        Ok(Self {
            program,
            args: iter.collect(),
        })
    }

    /// Spawn the greeter child process with `WAYLAND_DISPLAY` set and `GREETD_SOCK` inherited.
    pub fn spawn(&self, wayland_display: &str) -> Result<Child> {
        Command::new(&self.program)
            .args(&self.args)
            .env("WAYLAND_DISPLAY", wayland_display)
            .stdin(Stdio::null())
            .spawn()
            .with_context(|| format!("spawn greeter child '{}'", self.program))
    }
}

/// Strictly non-fatal, once-only argv-only Plymouth DRM handover controller.
///
/// When enabled (`--plymouth-handover`):
/// 1. On DRM startup (before taking DRM master), runs `plymouth deactivate` if `/run/plymouth/pid`
///    exists so Plymouth drops DRM master while keeping its `#0c0e11` splash on screen.
/// 2. After the first DRM frame is presented (first VBlank), runs `plymouth quit --retain-splash`
///    exactly once.
#[derive(Debug, Clone)]
pub struct PlymouthHandover {
    enabled: bool,
    pid_path: PathBuf,
    deactivated: bool,
    quit_sent: bool,
}

impl PlymouthHandover {
    /// Create a Plymouth handover controller using [`DEFAULT_PLYMOUTH_PID_PATH`].
    pub fn new(enabled: bool) -> Self {
        Self::with_pid_path(enabled, PathBuf::from(DEFAULT_PLYMOUTH_PID_PATH))
    }

    /// Create a Plymouth handover controller probing a custom PID file path (for unit tests).
    pub fn with_pid_path(enabled: bool, pid_path: PathBuf) -> Self {
        Self {
            enabled,
            pid_path,
            deactivated: false,
            quit_sent: false,
        }
    }

    /// Canonical argv for Plymouth DRM deactivation.
    pub const fn deactivate_argv() -> (&'static str, &'static [&'static str]) {
        ("plymouth", &["deactivate"])
    }

    /// Canonical argv for Plymouth splash-retaining quit after first DRM frame presentation.
    pub const fn quit_argv() -> (&'static str, &'static [&'static str]) {
        ("plymouth", &["quit", "--retain-splash"])
    }

    /// Return `true` if Plymouth handover was enabled via `--plymouth-handover`.
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Return `true` once `plymouth quit --retain-splash` has been attempted or skipped.
    pub const fn is_quit_complete(&self) -> bool {
        self.quit_sent
    }

    /// Return the configured Plymouth PID file path.
    pub fn pid_path(&self) -> &Path {
        &self.pid_path
    }

    /// Deactivate Plymouth before DRM modeset when enabled and Plymouth is running.
    pub fn on_drm_startup(&mut self) {
        self.on_drm_startup_with(run_plymouth_argv_nonfatal);
    }

    /// Deactivate Plymouth using a custom argv runner (deterministic test seam).
    pub fn on_drm_startup_with(&mut self, runner: impl FnOnce(&str, &[&str])) {
        if !self.enabled || self.deactivated || !self.pid_path.exists() {
            return;
        }
        self.deactivated = true;
        let (program, args) = Self::deactivate_argv();
        runner(program, args);
    }

    /// Quit Plymouth (`--retain-splash`) exactly once after the first DRM frame presents.
    pub fn on_first_frame_presented(&mut self) {
        self.on_first_frame_presented_with(run_plymouth_argv_nonfatal);
    }

    /// Quit Plymouth using a custom argv runner (deterministic test seam).
    pub fn on_first_frame_presented_with(&mut self, runner: impl FnOnce(&str, &[&str])) {
        if !self.enabled || self.quit_sent {
            return;
        }
        self.quit_sent = true;
        if !self.deactivated && !self.pid_path.exists() {
            return;
        }
        let (program, args) = Self::quit_argv();
        runner(program, args);
    }
}

fn run_plymouth_argv_nonfatal(program: &str, args: &[&str]) {
    match Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(status) if status.success() => {
            tracing::debug!(program, ?args, "Plymouth handover step completed");
        }
        Ok(status) => {
            tracing::debug!(
                program,
                ?args,
                code = ?status.code(),
                "Plymouth handover step exited non-zero (non-fatal)"
            );
        }
        Err(err) => {
            tracing::debug!(
                program,
                ?args,
                error = %err,
                "Plymouth binary unavailable (non-fatal)"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backdrop_clear_rgba_matches_hex_0c0e11() {
        assert_eq!((BACKDROP_CLEAR_RGBA[0] * 255.0).round() as u8, 0x0c);
        assert_eq!((BACKDROP_CLEAR_RGBA[1] * 255.0).round() as u8, 0x0e);
        assert_eq!((BACKDROP_CLEAR_RGBA[2] * 255.0).round() as u8, 0x11);
        assert_eq!(BACKDROP_CLEAR_RGBA[3], 1.0);
    }

    #[test]
    fn plymouth_handover_runs_deactivate_once_and_quit_retain_splash_once_after_first_frame() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let pid_path = dir.path().join("plymouth.pid");
        std::fs::write(&pid_path, b"42\n").unwrap_or_else(|e| panic!("write pid: {e}"));

        let mut handover = PlymouthHandover::with_pid_path(true, pid_path);
        let mut calls: Vec<(String, Vec<String>)> = Vec::new();
        let mut record = |prog: &str, args: &[&str]| {
            calls.push((
                prog.to_string(),
                args.iter().map(|s| (*s).to_string()).collect(),
            ));
        };

        handover.on_drm_startup_with(&mut record);
        handover.on_drm_startup_with(&mut record);
        assert!(!handover.is_quit_complete());

        handover.on_first_frame_presented_with(&mut record);
        handover.on_first_frame_presented_with(&mut record);
        assert!(handover.is_quit_complete());

        assert_eq!(
            calls,
            vec![
                ("plymouth".to_string(), vec!["deactivate".to_string()]),
                (
                    "plymouth".to_string(),
                    vec!["quit".to_string(), "--retain-splash".to_string()],
                ),
            ]
        );
    }

    #[test]
    fn plymouth_handover_is_noop_when_disabled_or_pid_file_absent() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let missing_pid = dir.path().join("missing.pid");
        let existing_pid = dir.path().join("present.pid");
        std::fs::write(&existing_pid, b"99\n").unwrap_or_else(|e| panic!("write pid: {e}"));

        let mut calls = 0usize;
        let mut absent = PlymouthHandover::with_pid_path(true, missing_pid);
        absent.on_drm_startup_with(|_, _| calls += 1);
        absent.on_first_frame_presented_with(|_, _| calls += 1);
        assert_eq!(calls, 0);

        let mut disabled = PlymouthHandover::with_pid_path(false, existing_pid);
        disabled.on_drm_startup_with(|_, _| calls += 1);
        disabled.on_first_frame_presented_with(|_, _| calls += 1);
        assert_eq!(calls, 0);
    }

    #[test]
    fn greeter_launch_spec_rejects_empty_command_and_preserves_argv() {
        assert!(GreeterLaunchSpec::from_argv(Vec::new()).is_err());
        assert!(GreeterLaunchSpec::from_argv(vec!["   ".to_string()]).is_err());

        let spec = GreeterLaunchSpec::from_argv(vec![
            "/usr/bin/alan-greeter".to_string(),
            "--mode".to_string(),
            "greeter".to_string(),
            "--default-compositor".to_string(),
            "alan-comp".to_string(),
        ])
        .unwrap_or_else(|e| panic!("valid greeter spec: {e}"));
        assert_eq!(spec.program, "/usr/bin/alan-greeter");
        assert_eq!(
            spec.args,
            vec!["--mode", "greeter", "--default-compositor", "alan-comp"]
        );
    }
}
