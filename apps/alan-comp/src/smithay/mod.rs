//! Linux Smithay `0.7.1` Wayland compositor backends for `alan-comp` (ADR-0076).
//!
//! Provides three runtime backends sharing one in-process [`AlanCompBackend`] and
//! [`state::SmithayCompState`]:
//! - `headless`: software `PixmanRenderer` + real `ListeningSocketSource` (`WAYLAND_DISPLAY`) for
//!   zero-GPU testing and headless CI.
//! - `winit`: nested windowed GLES compositor for desktop development.
//! - `drm`: native Linux KMS/DRM + `libinput` + `libseat` compositor.

#![cfg(target_os = "linux")]

pub mod drm;
mod handlers;
pub mod headless;
mod helpers;
mod session_lock;
#[cfg(test)]
mod session_lock_tests;
pub mod state;
pub mod surface_bridge;
mod surface_bridge_io;
mod surface_bridge_shm;
#[cfg(test)]
mod surface_bridge_tests;
pub mod winit;

use std::path::PathBuf;
use std::process::{Child, ExitStatus};
use std::sync::Arc;

use alan_sysfs::{AlanSysCompositorService, SysMountPolicy};
use anyhow::{Context, Result};
use smithay::reexports::calloop::LoopSignal;
use smithay::wayland::socket::ListeningSocketSource;
use tokio::runtime::Handle;
use tokio::signal::unix::{SignalKind, signal};

use crate::boot::GreeterLaunchSpec;
use crate::config::AlanCompConfig;
use crate::smithay::surface_bridge::SurfaceBridgeServer;
use crate::state::{AlanCompBackend, CompositorCommandReceiver};

/// Default bounded capacity for the `/mnt/sys/*` -> Smithay [`crate::CompositorCommand`] queue.
pub const DEFAULT_COMMAND_CHANNEL_CAPACITY: usize = 128;

/// Linux compositor backend selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// Headless Wayland + Pixman software renderer.
    Headless,
    /// Nested Winit + GLES renderer.
    Winit,
    /// Native Linux DRM/KMS + `libinput` + `libseat`.
    Drm,
}

/// Runtime options passed to Linux Smithay backends.
#[derive(Debug, Clone)]
pub struct SmithayRunOptions {
    /// Validated `alan-comp.toml` configuration.
    pub config: AlanCompConfig,
    /// Directory where `sys-{win,security,input,clipboard,display}.sock` are bound (`0700`).
    /// `None` in isolated `--greeter` mode (neither `/mnt/sys/*` nor surface bridge is bound).
    pub socket_dir: Option<PathBuf>,
    /// Mount authorization policy (`:ro`, `:rw`, or `--privileged-shell`).
    pub policy: SysMountPolicy,
    /// Optional explicit Wayland socket name inside `$XDG_RUNTIME_DIR` (auto `wayland-N` when `None`).
    pub wayland_socket: Option<String>,
    /// Optional greeter child process spawned once Wayland binds (`--greeter -- <cmd> [args...]`).
    pub greeter_cmd: Option<GreeterLaunchSpec>,
    /// Perform non-fatal Plymouth DRM handover (`deactivate` on startup, `quit --retain-splash`
    /// after the first presented DRM frame).
    pub plymouth_handover: bool,
}

/// Dispatch the selected Linux Smithay compositor backend until `SIGTERM`/`SIGINT` or exit.
pub fn run_backend(kind: BackendKind, opts: SmithayRunOptions, runtime: Handle) -> Result<()> {
    match kind {
        BackendKind::Headless => headless::run(opts, runtime),
        BackendKind::Winit => winit::run(opts, runtime),
        BackendKind::Drm => drm::run(opts, runtime),
    }
}

/// Bind a real Wayland listening socket (`wayland-N` auto or explicit name).
pub(crate) fn bind_wayland_socket(explicit: Option<&str>) -> Result<ListeningSocketSource> {
    match explicit.filter(|name| !name.is_empty()) {
        Some(name) => ListeningSocketSource::with_name(name)
            .with_context(|| format!("bind explicit Wayland socket '{name}'")),
        None => ListeningSocketSource::new_auto().context("bind automatic Wayland socket"),
    }
}

/// Create the in-process [`AlanCompBackend`], bind `/mnt/sys/*` when `opts.socket_dir` is
/// configured (omitted in isolated `--greeter` mode), and return `(backend, rx, service)`.
pub(crate) fn start_sysfs_service(
    opts: &SmithayRunOptions,
    runtime: &Handle,
) -> Result<(
    Arc<AlanCompBackend>,
    CompositorCommandReceiver,
    Option<AlanSysCompositorService>,
)> {
    let (backend, cmd_rx) = AlanCompBackend::with_command_channel(
        opts.config.clone(),
        DEFAULT_COMMAND_CHANNEL_CAPACITY,
    );
    let backend = Arc::new(backend);
    let service = if let Some(ref socket_dir) = opts.socket_dir {
        let bound = runtime
            .block_on(async {
                AlanSysCompositorService::bind(
                    socket_dir.clone(),
                    Arc::clone(&backend),
                    opts.policy,
                )
            })
            .context("bind AlanSysCompositorService Unix sockets")?;
        Some(bound)
    } else {
        None
    };
    Ok((backend, cmd_rx, service))
}

/// Bind the Shell-only Texture-in-Tile `SCM_RIGHTS` surface bridge (`sys-surface-bridge.sock`)
/// unless running in isolated `--greeter` mode.
pub(crate) fn start_surface_bridge(
    opts: &SmithayRunOptions,
    runtime: &Handle,
    loop_signal: LoopSignal,
) -> Result<Option<SurfaceBridgeServer>> {
    if opts.greeter_cmd.is_some() {
        return Ok(None);
    }
    let Some(ref socket_dir) = opts.socket_dir else {
        return Ok(None);
    };
    SurfaceBridgeServer::bind(socket_dir, runtime, loop_signal).map(Some)
}

/// Spawn the configured `--greeter` child process once `WAYLAND_DISPLAY` is bound.
pub(crate) fn spawn_greeter_child(
    spec: Option<&GreeterLaunchSpec>,
    wayland_display: &str,
) -> Result<Option<Child>> {
    let Some(spec) = spec else {
        return Ok(None);
    };
    let child = spec.spawn(wayland_display)?;
    tracing::info!(
        program = %spec.program,
        pid = child.id(),
        wayland_display,
        "spawned isolated greeter child"
    );
    Ok(Some(child))
}

/// Non-blocking check for whether the `--greeter` child process has exited.
pub(crate) fn poll_greeter_child_exited(child: &mut Option<Child>) -> Option<ExitStatus> {
    let proc_child = child.as_mut()?;
    match proc_child.try_wait() {
        Ok(Some(status)) => {
            *child = None;
            Some(status)
        }
        Ok(None) => None,
        Err(err) => {
            tracing::warn!(error = %err, "failed to poll greeter child process");
            None
        }
    }
}

/// Ensure any still-running `--greeter` child process is terminated and reaped on shutdown.
pub(crate) fn terminate_greeter_child(child: &mut Option<Child>) {
    if let Some(mut proc_child) = child.take()
        && matches!(proc_child.try_wait(), Ok(None))
    {
        let _ = proc_child.kill();
        let _ = proc_child.wait();
    }
}

/// Spawn a Tokio task that stops the calloop event loop cleanly on `SIGINT` or `SIGTERM`.
pub(crate) fn install_termination_signal(
    runtime: &Handle,
    loop_signal: LoopSignal,
) -> tokio::task::JoinHandle<()> {
    runtime.spawn(async move {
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
        tracing::info!("received termination signal; stopping alan-comp event loop");
        loop_signal.stop();
        loop_signal.wakeup();
    })
}

/// Shut down the signal watcher and optional `/mnt/sys/*` Unix-socket service cleanly.
pub(crate) fn shutdown_sysfs_service(
    runtime: &Handle,
    signal_task: tokio::task::JoinHandle<()>,
    service: Option<AlanSysCompositorService>,
) {
    signal_task.abort();
    if let Some(service) = service {
        runtime.block_on(service.shutdown());
    }
}
