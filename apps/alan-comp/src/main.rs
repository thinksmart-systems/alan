//! `alan-comp` CLI entrypoint (ADR-0076, Step 3).
//!
//! Exports `/srv/sys-{win,security,input,clipboard,display}` over `0700`/`0600` Unix-socket `aP`
//! directly from the in-process [`alan_comp::AlanCompBackend`]. On Linux, runs the native Smithay Wayland
//! compositor (`headless`/Pixman, `winit`/GLES, or `drm`/KMS + `libinput` + `libseat`); on
//! non-Linux hosts, `--backend headless` serves virtual `/mnt/sys/*` while `winit`/`drm` fail
//! closed cleanly.

use std::io::Write;
use std::path::PathBuf;
#[cfg(not(target_os = "linux"))]
use std::sync::Arc;

#[cfg(not(target_os = "linux"))]
use alan_comp::AlanCompBackend;
use alan_comp::{AlanCompConfig, GreeterLaunchSpec};
use alan_sysfs::SysMountPolicy;
use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};

/// Environment variable overriding the sysfs Unix socket directory.
const ENV_SYSFS_DIR: &str = "ALAN_SYSFS_DIR";

/// Compositor backend mode for `alan-comp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CompositorBackendKind {
    /// Virtual output (`HEADLESS-1`, 1920x1080@60Hz) serving `/mnt/sys/*` (and Wayland/Pixman on Linux).
    Headless,
    /// Nested windowed Wayland compositor via Smithay `winit` (Linux).
    Winit,
    /// Native Linux KMS/DRM + `libseat` + `libinput` compositor via Smithay (Linux).
    Drm,
}

/// Command-line flags for `alan-comp`.
#[derive(Debug, Parser)]
#[command(
    name = "alan-comp",
    about = "AlanOS native Wayland compositor core and /mnt/sys/* aP server"
)]
struct CliArgs {
    /// Compositor rendering/input backend (`headless`, `winit`, or `drm`).
    #[arg(long, value_enum, default_value_t = CompositorBackendKind::Drm)]
    backend: CompositorBackendKind,
    /// Directory where `sys-{win,security,input,clipboard,display}.sock` are bound (`0700`).
    #[arg(long = "socket-dir")]
    socket_dir: Option<PathBuf>,
    /// Explicit Wayland listening socket name inside `$XDG_RUNTIME_DIR` (Linux only; auto `wayland-N` when omitted).
    #[arg(long = "wayland-socket")]
    wayland_socket: Option<String>,
    /// Explicit TOML configuration file overriding layered `/etc/alan-os` + `~/.config/alan-os`.
    #[arg(long = "config")]
    config: Option<PathBuf>,
    /// Export all 5 compositor `/mnt/sys/*` domains read-only (`:ro`).
    #[arg(long = "read-only")]
    read_only: bool,
    /// Authorize shell-only privileged `ctl` verbs (`set-privacy`, `overlay-show`, `overlay-hide`).
    #[arg(long = "privileged-shell")]
    privileged_shell: bool,
    /// Print the canonical default `alan-comp.toml` configuration to stdout and exit.
    #[arg(long = "print-default-config")]
    print_default_config: bool,
    /// Run as an isolated minimal greeter compositor (no `/mnt/sys/*` or surface bridge),
    /// spawning the command after `--` and exiting when it exits.
    #[arg(long = "greeter")]
    greeter: bool,
    /// Perform non-fatal Plymouth DRM handover (`plymouth deactivate` on DRM startup,
    /// `plymouth quit --retain-splash` after the first presented DRM frame).
    #[arg(long = "plymouth-handover")]
    plymouth_handover: bool,
    /// Greeter child command and arguments passed after `--` when `--greeter` is set.
    #[arg(last = true, value_name = "GREETER_CMD")]
    greeter_cmd: Vec<String>,
}

fn resolve_greeter_spec(
    greeter: bool,
    greeter_cmd: Vec<String>,
) -> Result<Option<GreeterLaunchSpec>> {
    if greeter {
        Ok(Some(GreeterLaunchSpec::from_argv(greeter_cmd)?))
    } else if !greeter_cmd.is_empty() {
        bail!("trailing `-- <greeter-cmd>` requires `--greeter`");
    } else {
        Ok(None)
    }
}

fn resolve_socket_dir(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = explicit.filter(|p| !p.as_os_str().is_empty()) {
        return Ok(dir);
    }
    if let Some(env_dir) = std::env::var_os(ENV_SYSFS_DIR).filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(env_dir));
    }
    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(runtime_dir).join("alan").join("sys"));
    }
    bail!(
        "no sysfs socket directory specified; pass --socket-dir or set {ENV_SYSFS_DIR} / XDG_RUNTIME_DIR"
    );
}

const fn resolve_policy(read_only: bool, privileged_shell: bool) -> SysMountPolicy {
    if read_only {
        SysMountPolicy::read_only()
    } else if privileged_shell {
        SysMountPolicy::privileged_shell()
    } else {
        SysMountPolicy::read_write()
    }
}

fn main() -> Result<()> {
    let mut args = CliArgs::parse();
    if args.print_default_config {
        let mut out = std::io::stdout().lock();
        out.write_all(AlanCompConfig::default_toml().as_bytes())
            .context("write default alan-comp config to stdout")?;
        out.flush().context("flush stdout")?;
        return Ok(());
    }

    init_tracing();

    let greeter_spec = resolve_greeter_spec(args.greeter, std::mem::take(&mut args.greeter_cmd))?;
    let config = if greeter_spec.is_some() {
        match args.config.as_deref() {
            Some(path) => AlanCompConfig::load(Some(path))?,
            None => AlanCompConfig::default(),
        }
    } else {
        AlanCompConfig::load(args.config.as_deref())?
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("build tokio runtime")?;

    #[cfg(target_os = "linux")]
    {
        run_linux(args, config, greeter_spec, runtime.handle().clone())
    }
    #[cfg(not(target_os = "linux"))]
    {
        if greeter_spec.is_some() {
            bail!("alan-comp --greeter requires Linux (Smithay)");
        }
        runtime.block_on(async move {
            match args.backend {
                CompositorBackendKind::Headless => run_headless_non_linux(args, config).await,
                CompositorBackendKind::Winit => {
                    bail!(
                        "alan-comp --backend winit requires Linux (Smithay); use --backend headless for virtual /mnt/sys/* operation"
                    );
                }
                CompositorBackendKind::Drm => {
                    bail!(
                        "alan-comp --backend drm requires Linux (Smithay); use --backend headless for virtual /mnt/sys/* operation"
                    );
                }
            }
        })
    }
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

#[cfg(target_os = "linux")]
fn run_linux(
    args: CliArgs,
    config: AlanCompConfig,
    greeter_cmd: Option<GreeterLaunchSpec>,
    runtime: tokio::runtime::Handle,
) -> Result<()> {
    use alan_comp::smithay::{BackendKind, SmithayRunOptions, run_backend};

    let socket_dir = if greeter_cmd.is_some() {
        None
    } else {
        Some(resolve_socket_dir(args.socket_dir)?)
    };
    let policy = resolve_policy(args.read_only, args.privileged_shell);
    let kind = match args.backend {
        CompositorBackendKind::Headless => BackendKind::Headless,
        CompositorBackendKind::Winit => BackendKind::Winit,
        CompositorBackendKind::Drm => BackendKind::Drm,
    };
    let opts = SmithayRunOptions {
        config,
        socket_dir,
        policy,
        wayland_socket: args.wayland_socket,
        greeter_cmd,
        plymouth_handover: args.plymouth_handover,
    };
    // Run Smithay/Winit directly on the OS main thread (Winit requires main-thread EventLoop).
    run_backend(kind, opts, runtime)
}

#[cfg(not(target_os = "linux"))]
async fn run_headless_non_linux(args: CliArgs, config: AlanCompConfig) -> Result<()> {
    #[cfg(not(unix))]
    {
        let _ = (args, config);
        bail!("alan-comp --backend headless requires Unix domain sockets");
    }

    #[cfg(unix)]
    {
        use alan_sysfs::AlanSysCompositorService;

        let socket_dir = resolve_socket_dir(args.socket_dir)?;
        let policy = resolve_policy(args.read_only, args.privileged_shell);
        let backend = Arc::new(AlanCompBackend::new(config));
        backend
            .register_default_headless_output()
            .await
            .map_err(|code| anyhow::anyhow!("register default headless output: {code}"))?;
        let service = AlanSysCompositorService::bind(socket_dir.clone(), backend, policy)?;
        tracing::info!(
            socket_dir = %socket_dir.display(),
            writable = policy.writable,
            privileged_shell = policy.privileged_shell,
            "alan-comp headless /mnt/sys/* service ready"
        );
        wait_for_termination().await;
        tracing::info!("shutting down alan-comp headless service");
        service.shutdown().await;
        Ok(())
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
async fn wait_for_termination() {
    use tokio::signal::unix::{SignalKind, signal};

    let ctrl_c = tokio::signal::ctrl_c();
    let mut sigterm = signal(SignalKind::terminate()).ok();
    tokio::select! {
        _ = ctrl_c => {}
        _ = async {
            match sigterm.as_mut() {
                Some(sig) => {
                    let _ = sig.recv().await;
                }
                None => std::future::pending::<()>().await,
            }
        } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_flags_and_enforces_read_only_precedence() {
        let defaults = CliArgs::try_parse_from(["alan-comp"])
            .unwrap_or_else(|e| panic!("parse defaults: {e}"));
        assert_eq!(defaults.backend, CompositorBackendKind::Drm);
        assert!(defaults.socket_dir.is_none());
        assert!(defaults.config.is_none());
        assert!(!defaults.read_only);
        assert!(!defaults.privileged_shell);
        assert!(!defaults.print_default_config);
        assert!(!defaults.greeter);
        assert!(!defaults.plymouth_handover);
        assert!(defaults.greeter_cmd.is_empty());

        let parsed = CliArgs::try_parse_from([
            "alan-comp",
            "--backend",
            "headless",
            "--socket-dir",
            "/tmp/alan-sys",
            "--config",
            "/etc/alan-os/alan-comp.toml",
            "--read-only",
            "--privileged-shell",
        ])
        .unwrap_or_else(|e| panic!("parse full flags: {e}"));
        assert_eq!(parsed.backend, CompositorBackendKind::Headless);
        assert_eq!(parsed.socket_dir, Some(PathBuf::from("/tmp/alan-sys")));
        assert_eq!(
            parsed.config,
            Some(PathBuf::from("/etc/alan-os/alan-comp.toml"))
        );
        assert_eq!(
            resolve_policy(parsed.read_only, parsed.privileged_shell),
            SysMountPolicy::read_only()
        );
        assert_eq!(
            resolve_policy(false, true),
            SysMountPolicy::privileged_shell()
        );
        assert_eq!(resolve_policy(false, false), SysMountPolicy::read_write());
    }

    #[test]
    fn parses_greeter_and_plymouth_handover_flags_and_validates_trailing_cmd() {
        let greeter = CliArgs::try_parse_from([
            "alan-comp",
            "--greeter",
            "--plymouth-handover",
            "--backend",
            "headless",
            "--",
            "alan-greeter",
            "--mode",
            "greeter",
        ])
        .unwrap_or_else(|e| panic!("parse greeter flags: {e}"));
        assert!(greeter.greeter);
        assert!(greeter.plymouth_handover);
        assert_eq!(greeter.backend, CompositorBackendKind::Headless);
        let spec = resolve_greeter_spec(greeter.greeter, greeter.greeter_cmd)
            .unwrap_or_else(|e| panic!("resolve greeter spec: {e}"))
            .unwrap_or_else(|| panic!("expected Some(GreeterLaunchSpec)"));
        assert_eq!(spec.program, "alan-greeter");
        assert_eq!(spec.args, vec!["--mode", "greeter"]);

        assert!(resolve_greeter_spec(true, Vec::new()).is_err());
        assert!(resolve_greeter_spec(false, vec!["alan-greeter".to_string()]).is_err());
        assert!(
            resolve_greeter_spec(false, Vec::new())
                .unwrap_or_else(|e| panic!("normal session: {e}"))
                .is_none()
        );
    }
}
