//! Hidden internal CLI entrypoint running the `alan-sys-host` fault-domain process exporting
//! `/srv/sys-{audio,net,power}` over Unix-socket `aP`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use alan_service_manager::sysfs::{
    AlanSysHostService, LinuxHostBackend, LinuxHostConfig, SysMountPolicy,
};
use anyhow::Result;
use clap::Args;

use super::fileserver_sys_compositor::ENV_SYSFS_DIR;

/// Hidden arguments for `alan __fileserver-sys-host`.
#[derive(Debug, Default, Args)]
pub struct FileserverSysHostArgs {
    /// Directory where `sys-{audio,net,power}.sock` are bound (`0700`).
    #[arg(long = "socket-dir", hide = true)]
    pub socket_dir: Option<PathBuf>,
    /// Export every system-host domain read-only (`:ro`, rejecting `ctl` writes at `open`).
    #[arg(long = "read-only", hide = true)]
    pub read_only: bool,
    /// Authorize shell-only privileged `ctl` verbs (`lock`, `suspend`).
    #[arg(long = "privileged-shell", hide = true)]
    pub privileged_shell: bool,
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

fn resolve_policy(args: &FileserverSysHostArgs) -> SysMountPolicy {
    if args.read_only {
        SysMountPolicy::read_only()
    } else if args.privileged_shell {
        SysMountPolicy::privileged_shell()
    } else {
        SysMountPolicy::read_write()
    }
}

/// Bind and serve `/srv/sys-{audio,net,power}` until Ctrl-C or SIGTERM.
pub async fn run(args: FileserverSysHostArgs) -> Result<()> {
    #[cfg(not(unix))]
    {
        let _ = args;
        anyhow::bail!("alan __fileserver-sys-host requires Unix domain sockets");
    }

    #[cfg(unix)]
    {
        let socket_dir = resolve_socket_dir(args.socket_dir.clone())?;
        let policy = resolve_policy(&args);
        let backend = Arc::new(LinuxHostBackend::new(LinuxHostConfig::default()));
        let _ = backend.refresh_all().await;
        let service = AlanSysHostService::bind(socket_dir, Arc::clone(&backend), policy)?;
        let (observer_stop_tx, observer_stop_rx) = tokio::sync::watch::channel(false);
        let observer_task =
            backend.spawn_event_observer(observer_stop_rx, Duration::from_millis(1000));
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
    fn parses_sys_host_flags_and_skips_product_stores() {
        let parsed = Cli::try_parse_from(["alan", "__fileserver-sys-host"])
            .unwrap_or_else(|e| panic!("parse default: {e}"));
        assert!(!uses_product_stores(parsed.command.as_ref()));
        assert!(matches!(
            parsed.command,
            Some(Commands::FileserverSysHost(FileserverSysHostArgs {
                socket_dir: None,
                read_only: false,
                privileged_shell: false,
            }))
        ));

        let with_ro = Cli::try_parse_from([
            "alan",
            "__fileserver-sys-host",
            "--socket-dir",
            "/tmp/alan-sys",
            "--read-only",
            "--privileged-shell",
        ])
        .unwrap_or_else(|e| panic!("parse ro flags: {e}"));
        let Some(Commands::FileserverSysHost(ro_args)) = with_ro.command else {
            panic!("expected FileserverSysHost command");
        };
        assert_eq!(ro_args.socket_dir, Some(PathBuf::from("/tmp/alan-sys")));
        assert_eq!(resolve_policy(&ro_args), SysMountPolicy::read_only());

        let with_priv =
            Cli::try_parse_from(["alan", "__fileserver-sys-host", "--privileged-shell"])
                .unwrap_or_else(|e| panic!("parse privileged flags: {e}"));
        let Some(Commands::FileserverSysHost(priv_args)) = with_priv.command else {
            panic!("expected FileserverSysHost command");
        };
        assert_eq!(
            resolve_policy(&priv_args),
            SysMountPolicy::privileged_shell()
        );

        let default_args = FileserverSysHostArgs::default();
        assert_eq!(resolve_policy(&default_args), SysMountPolicy::read_write());
    }
}
