//! Hidden internal CLI entrypoint running the `alan-sys-compositor` (`niri`) fault-domain
//! process exporting `/srv/sys-{win,security,input,clipboard,display}` over Unix-socket `aP`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use alan_service_manager::sysfs::{
    AlanSysCompositorService, NiriCompositorBackend, NiriCompositorConfig, SysMountPolicy,
};
use anyhow::Result;
use clap::Args;

/// Environment variable selecting the runtime directory for `/srv/sys-*.sock`.
pub const ENV_SYSFS_DIR: &str = "ALAN_SYSFS_DIR";

/// Hidden arguments for `alan __fileserver-sys-compositor`.
#[derive(Debug, Default, Args)]
pub struct FileserverSysCompositorArgs {
    /// Directory where `sys-{win,security,input,clipboard,display}.sock` are bound (`0700`).
    #[arg(long = "socket-dir", hide = true)]
    pub socket_dir: Option<PathBuf>,
    /// Explicit `niri` IPC Unix socket path (defaults to `$NIRI_SOCKET`).
    #[arg(long = "niri-socket", hide = true)]
    pub niri_socket: Option<PathBuf>,
    /// Export every compositor domain read-only (`:ro`, rejecting `ctl` writes at `open`).
    #[arg(long = "read-only", hide = true)]
    pub read_only: bool,
    /// Authorize shell-only privileged `ctl` verbs (`set-privacy`, `overlay-show`, `overlay-hide`).
    #[arg(long = "privileged-shell", hide = true)]
    pub privileged_shell: bool,
    /// Permit sensitive reads while `secure_input == unverifiable` (non-persistent opt-in).
    #[arg(long = "allow-unverified-capture", hide = true)]
    pub allow_unverified_capture: bool,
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
    anyhow::bail!(
        "no sysfs socket directory specified; pass --socket-dir or set {ENV_SYSFS_DIR} / XDG_RUNTIME_DIR"
    );
}

fn resolve_policy(args: &FileserverSysCompositorArgs) -> SysMountPolicy {
    let base = if args.read_only {
        SysMountPolicy::read_only()
    } else if args.privileged_shell {
        SysMountPolicy::privileged_shell()
    } else {
        SysMountPolicy::read_write()
    };
    base.with_allow_unverified_capture(args.allow_unverified_capture)
}

/// Bind and serve `/srv/sys-{win,security,input,clipboard,display}` until Ctrl-C or SIGTERM.
pub async fn run(args: FileserverSysCompositorArgs) -> Result<()> {
    #[cfg(not(unix))]
    {
        let _ = args;
        anyhow::bail!("alan __fileserver-sys-compositor requires Unix domain sockets");
    }

    #[cfg(unix)]
    {
        let socket_dir = resolve_socket_dir(args.socket_dir.clone())?;
        let niri_socket = args.niri_socket.clone().or_else(|| {
            std::env::var_os("NIRI_SOCKET")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        });
        let policy = resolve_policy(&args);
        let backend = Arc::new(NiriCompositorBackend::new(NiriCompositorConfig {
            niri_socket,
        }));
        let _ = backend.refresh_from_niri().await;
        let service = AlanSysCompositorService::bind(socket_dir, Arc::clone(&backend), policy)?;
        let (observer_stop_tx, observer_stop_rx) = tokio::sync::watch::channel(false);
        let observer_task =
            backend.spawn_event_observer(observer_stop_rx, Duration::from_millis(500));
        wait_for_termination().await;
        let _ = observer_stop_tx.send(true);
        let _ = observer_task.await;
        service.shutdown().await;
        Ok(())
    }
}

#[cfg(unix)]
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
    use clap::Parser;

    use super::*;
    use crate::cli::dispatch::{Cli, Commands, uses_product_stores};

    #[test]
    fn parses_sys_compositor_flags_and_skips_product_stores() {
        let parsed = Cli::try_parse_from(["alan", "__fileserver-sys-compositor"])
            .unwrap_or_else(|e| panic!("parse default: {e}"));
        assert!(!uses_product_stores(parsed.command.as_ref()));
        assert!(matches!(
            parsed.command,
            Some(Commands::FileserverSysCompositor(
                FileserverSysCompositorArgs {
                    socket_dir: None,
                    niri_socket: None,
                    read_only: false,
                    privileged_shell: false,
                    allow_unverified_capture: false,
                }
            ))
        ));

        let with_flags = Cli::try_parse_from([
            "alan",
            "__fileserver-sys-compositor",
            "--socket-dir",
            "/tmp/alan-sys",
            "--niri-socket",
            "/tmp/niri.sock",
            "--read-only",
            "--privileged-shell",
        ])
        .unwrap_or_else(|e| panic!("parse flags: {e}"));
        let Some(Commands::FileserverSysCompositor(args)) = with_flags.command else {
            panic!("expected FileserverSysCompositor command");
        };
        assert_eq!(resolve_policy(&args), SysMountPolicy::read_only());
    }
}
