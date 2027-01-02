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
pub mod state;
pub mod surface_bridge;
mod surface_bridge_io;
mod surface_bridge_shm;
#[cfg(test)]
mod surface_bridge_tests;
pub mod winit;

use std::path::PathBuf;
use std::sync::Arc;

use alan_sysfs::{AlanSysCompositorService, SysMountPolicy};
use anyhow::{Context, Result};
use smithay::reexports::calloop::LoopSignal;
use smithay::wayland::socket::ListeningSocketSource;
use tokio::runtime::Handle;
use tokio::signal::unix::{SignalKind, signal};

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
    pub socket_dir: PathBuf,
    /// Mount authorization policy (`:ro`, `:rw`, or `--privileged-shell`).
    pub policy: SysMountPolicy,
    /// Optional explicit Wayland socket name inside `$XDG_RUNTIME_DIR` (auto `wayland-N` when `None`).
    pub wayland_socket: Option<String>,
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

/// Create the in-process [`AlanCompBackend`], bind `/mnt/sys/*`, and return `(backend, rx, service)`.
pub(crate) fn start_sysfs_service(
    opts: &SmithayRunOptions,
    runtime: &Handle,
) -> Result<(
    Arc<AlanCompBackend>,
    CompositorCommandReceiver,
    AlanSysCompositorService,
)> {
    let (backend, cmd_rx) = AlanCompBackend::with_command_channel(
        opts.config.clone(),
        DEFAULT_COMMAND_CHANNEL_CAPACITY,
    );
    let backend = Arc::new(backend);
    let service = runtime
        .block_on(async {
            AlanSysCompositorService::bind(
                opts.socket_dir.clone(),
                Arc::clone(&backend),
                opts.policy,
            )
        })
        .context("bind AlanSysCompositorService Unix sockets")?;
    Ok((backend, cmd_rx, service))
}

/// Bind the Shell-only Texture-in-Tile `SCM_RIGHTS` surface bridge (`sys-surface-bridge.sock`).
pub(crate) fn start_surface_bridge(
    opts: &SmithayRunOptions,
    runtime: &Handle,
    loop_signal: LoopSignal,
) -> Result<SurfaceBridgeServer> {
    SurfaceBridgeServer::bind(&opts.socket_dir, runtime, loop_signal)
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

/// Shut down the signal watcher and `/mnt/sys/*` Unix-socket service cleanly.
pub(crate) fn shutdown_sysfs_service(
    runtime: &Handle,
    signal_task: tokio::task::JoinHandle<()>,
    service: AlanSysCompositorService,
) {
    signal_task.abort();
    runtime.block_on(service.shutdown());
}
