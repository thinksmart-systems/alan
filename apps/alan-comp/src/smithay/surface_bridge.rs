//! Shell-only `SCM_RIGHTS` Texture-in-Tile surface bridge server for Smithay (`ADR-0076`).
//!
//! Binds `<socket_dir>/sys-surface-bridge.sock` (`0700`/`0600`, same-UID fail-closed) alongside
//! `/mnt/sys/*`, exporting live external Wayland window buffers (`DMA-BUF` or sealed private
//! `memfd` copies of `wl_shm` buffers) and `xdg_popup` anchors to the fullscreen `Board` Shell
//! (`apps/alan-gui`), and routing `SetTileGeometry`, `ReleaseFrame`, and `RouteInput` commands
//! back into [`SmithayCompState`].
//!
//! Security & lifecycle invariants:
//! - **Self-mirror exclusion**: never exports the Shell's own Wayland window (identified by
//!   `app_id == "systems.thinksmart.alan"` or kernel-attested `PeerCredentials.pid`).
//! - **Fail-closed lock redaction**: whenever `LockState != Unlocked`, exports `FrameReady` with
//!   `privacy_redacted = true` and **zero** file descriptors.
//! - **Seamless Shell restart survival**: all external Wayland clients remain alive across Shell
//!   disconnects; `alan-comp` immediately resumes its built-in horizontal fallback layout strip
//!   until a new Shell connects, then snapshots and exports every surviving window and popup.

#![cfg(target_os = "linux")]

use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use alan_sysfs::surface_bridge::{
    CompositorToShellMessage, PopupSurfaceState, SURFACE_BRIDGE_PROTOCOL_VERSION,
    ShellToCompositorMessage, SurfaceBridgeListener, SurfaceBridgeStream,
};
use alan_sysfs::{LockState, SysCompositorBackend, WindowRect};
use anyhow::{Context, Result};
use smithay::backend::renderer::utils::Buffer as RendererBuffer;
use smithay::reexports::calloop::LoopSignal;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::Size;
use smithay::wayland::shell::xdg::ToplevelSurface;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::smithay::helpers::read_toplevel_identity;
use crate::smithay::state::SmithayCompState;
use crate::smithay::surface_bridge_io::{
    build_redacted_descriptor, extract_surface_frame_for_export, surface_buffer_scale,
};

/// Canonical `app_id` of the fullscreen `Board` Shell (`apps/alan-gui`), excluded from export.
pub const SHELL_APP_ID: &str = "systems.thinksmart.alan";

/// Maximum unacknowledged in-flight frames per external window before dropping stale intermediates.
/// Triple-buffered so the Shell can retain the currently displayed DMA-BUF while importing the next.
const MAX_IN_FLIGHT_FRAMES: usize = 3;

/// Handshake read/write timeout for newly accepted Shell connections.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Bounded capacity of the inbound Tokio -> calloop event channel.
const INBOUND_CHANNEL_CAPACITY: usize = 256;

/// Bounded capacity of the per-Shell outbound calloop -> Tokio writer channel.
const OUTBOUND_CHANNEL_CAPACITY: usize = 64;

/// Outbound frame/event queued from the calloop thread to the active Shell writer task.
pub(crate) struct OutboundBridgeMsg {
    pub(crate) msg: CompositorToShellMessage,
    pub(crate) fds: Vec<OwnedFd>,
}

/// Inbound lifecycle or protocol event forwarded from the Tokio accept/reader tasks to calloop.
enum BridgeInboundEvent {
    ShellConnected {
        generation: u64,
        shell_pid: Option<u32>,
        shell_name: String,
        out_tx: mpsc::Sender<OutboundBridgeMsg>,
        outbound_drain_wake: Arc<AtomicBool>,
        loop_signal: LoopSignal,
    },
    ShellDisconnected {
        generation: u64,
    },
    Message {
        generation: u64,
        msg: ShellToCompositorMessage,
    },
}

/// Wrapper implementing [`std::fmt::Debug`] for [`LoopSignal`] so [`SurfaceBridgeState`] keeps
/// its derived `Debug` impl.
#[derive(Clone)]
struct DebugLoopSignal(LoopSignal);

impl std::fmt::Debug for DebugLoopSignal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LoopSignal")
    }
}

/// Active tile placement metadata assigned to an external window by the connected `Board` Shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileGeometry {
    /// Tile logical width in pixels.
    pub width: u32,
    /// Tile logical height in pixels.
    pub height: u32,
    /// Tile screen X origin in compositor logical coordinates.
    pub screen_x: i32,
    /// Tile screen Y origin in compositor logical coordinates.
    pub screen_y: i32,
    /// Whether the tile is currently visible in the `Board` viewport.
    pub visible: bool,
    /// Whether the tile qualifies for DRM Direct Scanout when fullscreen/unoccluded.
    pub direct_scanout_eligible: bool,
}

#[derive(Debug, Default)]
struct BridgeWindowState {
    next_seq: u64,
    /// In-flight `(seq, Option<RendererBuffer>)` entries; retaining a cloned Smithay `Buffer`
    /// keeps `wl_buffer.release` deferred for zero-copy `DMA-BUF` frames until the Shell sends
    /// `ReleaseFrame` (or disconnects / unmaps / locks).
    in_flight_frames: VecDeque<(u64, Option<RendererBuffer>)>,
    pending_export: bool,
    tile: Option<TileGeometry>,
    exported: bool,
}

/// Per-compositor Texture-in-Tile state owned by [`SmithayCompState`].
#[derive(Debug, Default)]
pub struct SurfaceBridgeState {
    active_generation: u64,
    shell_connected: bool,
    active_shell_pid: Option<u32>,
    out_tx: Option<mpsc::Sender<OutboundBridgeMsg>>,
    outbound_drain_wake: Option<Arc<AtomicBool>>,
    loop_signal: Option<DebugLoopSignal>,
    pending_control_msgs: VecDeque<CompositorToShellMessage>,
    windows: HashMap<String, BridgeWindowState>,
    pub(crate) emitted_popups: HashMap<String, PopupSurfaceState>,
    last_lock_state: Option<LockState>,
}

impl SurfaceBridgeState {
    /// Return `true` when an authenticated `Board` Shell is currently attached.
    pub fn is_shell_connected(&self) -> bool {
        self.shell_connected
    }

    /// Return `true` when `window_id` currently has an active Shell-assigned [`TileGeometry`].
    pub fn has_tile_geometry(&self, window_id: &str) -> bool {
        self.shell_connected
            && self
                .windows
                .get(window_id)
                .is_some_and(|st| st.tile.is_some())
    }

    /// Return `true` when `window_id` is actively bridged (exported or queued for export) to the
    /// connected `Board` Shell and should therefore be suppressed from native toplevel rendering.
    pub fn is_window_exported(&self, window_id: &str) -> bool {
        self.shell_connected
            && self
                .windows
                .get(window_id)
                .is_some_and(|st| st.exported || st.pending_export)
    }

    /// Return the Shell-assigned [`TileGeometry`] for `window_id`, if any.
    pub fn tile_geometry(&self, window_id: &str) -> Option<TileGeometry> {
        if !self.shell_connected {
            return None;
        }
        self.windows.get(window_id).and_then(|st| st.tile)
    }

    #[cfg(test)]
    pub(crate) fn attach_bounded_test_outbound_queue(
        &mut self,
        capacity: usize,
    ) -> (mpsc::Receiver<OutboundBridgeMsg>, Arc<AtomicBool>) {
        let (tx, rx) = mpsc::channel::<OutboundBridgeMsg>(capacity);
        let wake = Arc::new(AtomicBool::new(false));
        self.shell_connected = true;
        self.last_lock_state = Some(LockState::Unlocked);
        self.out_tx = Some(tx);
        self.outbound_drain_wake = Some(Arc::clone(&wake));
        (rx, wake)
    }

    #[cfg(test)]
    pub(crate) fn pending_control_msg_count(&self) -> usize {
        self.pending_control_msgs.len()
    }
}

/// Background Tokio listener managing `<socket_dir>/sys-surface-bridge.sock` (`0700`/`0600`).
pub struct SurfaceBridgeServer {
    inbound_rx: mpsc::Receiver<BridgeInboundEvent>,
    shutdown_tx: watch::Sender<bool>,
    accept_task: Option<JoinHandle<()>>,
}

impl SurfaceBridgeServer {
    /// Bind `sys-surface-bridge.sock` inside `socket_dir` and spawn its async accept loop.
    pub fn bind(socket_dir: &Path, runtime: &Handle, loop_signal: LoopSignal) -> Result<Self> {
        let listener = runtime
            .block_on(async { SurfaceBridgeListener::bind(socket_dir) })
            .with_context(|| format!("bind SurfaceBridgeListener in {}", socket_dir.display()))?;
        tracing::info!(
            socket = %listener.socket_path().display(),
            "alan-comp Texture-in-Tile surface bridge listening"
        );
        let (inbound_tx, inbound_rx) = mpsc::channel(INBOUND_CHANNEL_CAPACITY);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let accept_task = runtime.spawn(run_accept_loop(
            listener,
            inbound_tx,
            shutdown_rx,
            loop_signal,
        ));
        Ok(Self {
            inbound_rx,
            shutdown_tx,
            accept_task: Some(accept_task),
        })
    }

    /// Non-blocking drain of the next inbound bridge event, if any.
    fn try_recv_event(&mut self) -> Option<BridgeInboundEvent> {
        self.inbound_rx.try_recv().ok()
    }

    /// Gracefully stop the surface bridge accept loop and drop its Unix socket listener.
    pub fn shutdown(mut self, runtime: &Handle) {
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.accept_task.take() {
            task.abort();
            let _ = runtime.block_on(task);
        }
    }
}

impl Drop for SurfaceBridgeServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.accept_task.take() {
            task.abort();
        }
    }
}

async fn run_accept_loop(
    listener: SurfaceBridgeListener,
    inbound_tx: mpsc::Sender<BridgeInboundEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
    loop_signal: LoopSignal,
) {
    let mut generation: u64 = 0;
    let mut active_reader: Option<JoinHandle<()>> = None;
    let mut active_writer: Option<JoinHandle<()>> = None;

    loop {
        let accepted = tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = listener.accept() => res,
        };

        let (stream, creds) = match accepted {
            Ok(pair) => pair,
            Err(err) => {
                tracing::warn!(error = %err, "surface bridge accept failed");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };

        let shell_name = match perform_handshake(&stream).await {
            Ok(name) => name,
            Err(err) => {
                tracing::warn!(
                    peer_uid = creds.uid,
                    peer_pid = ?creds.pid,
                    error = %err,
                    "surface bridge handshake rejected"
                );
                continue;
            }
        };

        // Abort any superseded Shell session before attaching the new one.
        if let Some(task) = active_reader.take() {
            task.abort();
        }
        if let Some(task) = active_writer.take() {
            task.abort();
        }

        generation = generation.saturating_add(1);
        let (out_tx, mut out_rx) = mpsc::channel::<OutboundBridgeMsg>(OUTBOUND_CHANNEL_CAPACITY);
        let outbound_drain_wake = Arc::new(AtomicBool::new(false));
        if inbound_tx
            .send(BridgeInboundEvent::ShellConnected {
                generation,
                shell_pid: creds.pid,
                shell_name: shell_name.clone(),
                out_tx,
                outbound_drain_wake: Arc::clone(&outbound_drain_wake),
                loop_signal: loop_signal.clone(),
            })
            .await
            .is_err()
        {
            break;
        }
        loop_signal.wakeup();

        let shared = Arc::new(stream);
        let writer_stream = Arc::clone(&shared);
        let mut writer_shutdown = shutdown_rx.clone();
        let writer_inbound = inbound_tx.clone();
        let writer_signal = loop_signal.clone();
        let writer_drain_wake = Arc::clone(&outbound_drain_wake);
        let writer_task = tokio::spawn(async move {
            loop {
                let item = tokio::select! {
                    changed = writer_shutdown.changed() => {
                        if changed.is_err() || *writer_shutdown.borrow() {
                            break;
                        }
                        continue;
                    }
                    msg = out_rx.recv() => match msg {
                        Some(item) => item,
                        None => break,
                    }
                };
                let borrowed: Vec<BorrowedFd<'_>> = item.fds.iter().map(AsFd::as_fd).collect();
                if let Err(err) = writer_stream
                    .send_compositor_message(&item.msg, &borrowed)
                    .await
                {
                    tracing::debug!(generation, error = %err, "surface bridge writer closed");
                    let _ = writer_inbound
                        .try_send(BridgeInboundEvent::ShellDisconnected { generation });
                    writer_signal.wakeup();
                    break;
                }
                if writer_drain_wake.swap(false, Ordering::SeqCst) {
                    writer_signal.wakeup();
                }
            }
        });

        let reader_stream = Arc::clone(&shared);
        let mut reader_shutdown = shutdown_rx.clone();
        let reader_inbound = inbound_tx.clone();
        let reader_signal = loop_signal.clone();
        let reader_task = tokio::spawn(async move {
            loop {
                let msg = tokio::select! {
                    changed = reader_shutdown.changed() => {
                        if changed.is_err() || *reader_shutdown.borrow() {
                            break;
                        }
                        continue;
                    }
                    res = reader_stream.recv_shell_message() => res,
                };
                match msg {
                    Ok(ShellToCompositorMessage::Hello { .. }) => {
                        tracing::warn!(generation, "duplicate Hello on surface bridge; closing");
                        break;
                    }
                    Ok(valid_msg) => {
                        if reader_inbound
                            .send(BridgeInboundEvent::Message {
                                generation,
                                msg: valid_msg,
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                        reader_signal.wakeup();
                    }
                    Err(err) => {
                        tracing::debug!(generation, error = %err, "surface bridge reader closed");
                        break;
                    }
                }
            }
            let _ = reader_inbound
                .send(BridgeInboundEvent::ShellDisconnected { generation })
                .await;
            reader_signal.wakeup();
        });

        active_writer = Some(writer_task);
        active_reader = Some(reader_task);
        tracing::info!(
            generation,
            shell_name,
            shell_pid = ?creds.pid,
            "connected Board Shell on Texture-in-Tile surface bridge"
        );
    }

    if let Some(task) = active_reader.take() {
        task.abort();
    }
    if let Some(task) = active_writer.take() {
        task.abort();
    }
}

async fn perform_handshake(stream: &SurfaceBridgeStream) -> Result<String> {
    let first = tokio::time::timeout(HANDSHAKE_TIMEOUT, stream.recv_shell_message())
        .await
        .context("timed out waiting for Shell Hello")?
        .context("read Shell Hello")?;
    let ShellToCompositorMessage::Hello {
        protocol_version,
        shell_name,
    } = first
    else {
        anyhow::bail!("expected Shell Hello as first surface bridge message");
    };
    if protocol_version != SURFACE_BRIDGE_PROTOCOL_VERSION {
        anyhow::bail!(
            "unsupported surface bridge protocol version {protocol_version} (expected {SURFACE_BRIDGE_PROTOCOL_VERSION})"
        );
    }
    let ack = CompositorToShellMessage::HelloAck {
        protocol_version: SURFACE_BRIDGE_PROTOCOL_VERSION,
        compositor: "alan-comp".to_string(),
    };
    tokio::time::timeout(HANDSHAKE_TIMEOUT, stream.send_compositor_message(&ack, &[]))
        .await
        .context("timed out sending HelloAck")?
        .context("send HelloAck")?;
    Ok(shell_name)
}

impl SmithayCompState {
    /// Drain all pending Shell lifecycle and protocol events from [`SurfaceBridgeServer`] and
    /// react to session lock-state transitions.
    pub fn drain_surface_bridge(&mut self, bridge: &mut SurfaceBridgeServer) {
        while let Some(event) = bridge.try_recv_event() {
            match event {
                BridgeInboundEvent::ShellConnected {
                    generation,
                    shell_pid,
                    shell_name,
                    out_tx,
                    outbound_drain_wake,
                    loop_signal,
                } => {
                    tracing::info!(
                        generation,
                        shell_name,
                        shell_pid = ?shell_pid,
                        "attaching Board Shell session to SmithayCompState"
                    );
                    self.surface_bridge.active_generation = generation;
                    self.surface_bridge.shell_connected = true;
                    self.surface_bridge.active_shell_pid = shell_pid;
                    self.surface_bridge.out_tx = Some(out_tx);
                    self.surface_bridge.outbound_drain_wake = Some(outbound_drain_wake);
                    self.surface_bridge.loop_signal = Some(DebugLoopSignal(loop_signal));
                    self.surface_bridge.pending_control_msgs.clear();
                    self.surface_bridge.emitted_popups.clear();
                    self.surface_bridge.last_lock_state = Some(self.current_lock_state());
                    for win_state in self.surface_bridge.windows.values_mut() {
                        win_state.in_flight_frames.clear();
                        win_state.pending_export = false;
                        win_state.tile = None;
                        win_state.exported = false;
                    }
                    self.last_configured.clear();
                    self.last_win_gen = 0;
                    self.sync_layout_to_wayland();
                    self.snapshot_all_external_windows_to_bridge();
                    self.sync_popup_anchors_to_bridge();
                }
                BridgeInboundEvent::ShellDisconnected { generation } => {
                    if generation != self.surface_bridge.active_generation {
                        continue;
                    }
                    tracing::info!(
                        generation,
                        "Board Shell disconnected; resuming built-in fallback tiling layout"
                    );
                    self.surface_bridge.shell_connected = false;
                    self.surface_bridge.active_shell_pid = None;
                    self.surface_bridge.out_tx = None;
                    self.surface_bridge.outbound_drain_wake = None;
                    self.surface_bridge.loop_signal = None;
                    self.surface_bridge.pending_control_msgs.clear();
                    self.surface_bridge.emitted_popups.clear();
                    self.surface_bridge.last_lock_state = None;
                    for win_state in self.surface_bridge.windows.values_mut() {
                        win_state.in_flight_frames.clear();
                        win_state.pending_export = false;
                        win_state.tile = None;
                        win_state.exported = false;
                    }
                    // Force immediate fallback horizontal layout reconfiguration for all surviving
                    // Wayland clients without closing or interrupting any window.
                    self.last_configured.clear();
                    self.last_win_gen = 0;
                    self.sync_layout_to_wayland();
                }
                BridgeInboundEvent::Message { generation, msg } => {
                    if generation != self.surface_bridge.active_generation {
                        continue;
                    }
                    self.handle_shell_bridge_message(msg);
                }
            }
        }

        // If session lock posture changed while a Shell is attached, immediately re-export all
        // external windows (redacted with 0 fds when locked, or live buffers when unlocked).
        self.sync_lock_state_to_bridge_now();
        if self.surface_bridge.shell_connected {
            self.flush_pending_bridge_exports();
        }
    }

    /// Synchronize the latest `LockState` onto the connected Shell immediately (re-exporting
    /// zero-FD redacted frames on lock or live frames on unlock).
    pub(crate) fn sync_lock_state_to_bridge_now(&mut self) {
        if !self.surface_bridge.shell_connected {
            return;
        }
        let lock_state = self.current_lock_state();
        if self.surface_bridge.last_lock_state != Some(lock_state) {
            self.surface_bridge.last_lock_state = Some(lock_state);
            for win_state in self.surface_bridge.windows.values_mut() {
                win_state.in_flight_frames.clear();
                win_state.pending_export = false;
            }
            self.snapshot_all_external_windows_to_bridge();
        }
    }

    /// Return `true` when `window_id` belongs to the `Board` Shell itself and must never be
    /// exported back into the Shell as a Texture-in-Tile mirror.
    pub(crate) fn is_shell_window(&self, window_id: &str) -> bool {
        let Some(toplevel) = self.mapped_toplevels.get(window_id) else {
            return false;
        };
        let surface = toplevel.wl_surface();
        let (app_id, _) = read_toplevel_identity(surface);
        if app_id.as_deref() == Some(SHELL_APP_ID) {
            return true;
        }
        if let Some(shell_pid) = self.surface_bridge.active_shell_pid {
            let client_pid = self
                .display_handle
                .get_client(surface.id())
                .ok()
                .and_then(|client| client.get_credentials(&self.display_handle).ok())
                .and_then(|cred| u32::try_from(cred.pid).ok());
            if client_pid == Some(shell_pid) {
                return true;
            }
        }
        false
    }

    /// Return `true` when an authenticated `Board` Shell is connected AND has a mapped Wayland
    /// toplevel hosting the fullscreen `Board`.
    pub(crate) fn has_mapped_shell_window(&self) -> bool {
        self.surface_bridge.shell_connected
            && self
                .mapped_toplevels
                .keys()
                .any(|id| self.is_shell_window(id))
    }

    /// Return `true` when `surface` is the root `wl_surface` of a mapped `Board` Shell window.
    pub(crate) fn is_shell_surface(&self, surface: &WlSurface) -> bool {
        self.surface_to_window
            .get(&surface.id())
            .is_some_and(|id| self.is_shell_window(id))
    }

    /// Return `true` when `surface` is the root `wl_surface` of an external window currently
    /// bridged into the connected `Board` Shell.
    pub(crate) fn is_surface_exported(&self, surface: &WlSurface) -> bool {
        self.surface_to_window
            .get(&surface.id())
            .is_some_and(|id| self.surface_bridge.is_window_exported(id))
    }

    /// Return the full usable output `(WindowRect, Option<output_name>)` for a mapped Shell window
    /// while the `Board` Shell is connected, keeping `Board` fullscreen across the output.
    pub(crate) fn shell_fullscreen_rect(
        &self,
        window_id: &str,
    ) -> Option<(WindowRect, Option<String>)> {
        if !self.surface_bridge.shell_connected || !self.is_shell_window(window_id) {
            return None;
        }
        let owner_name = self
            .runtime
            .block_on(self.backend.window_render_geometries())
            .into_iter()
            .find(|(id, _, _, _)| id == window_id)
            .and_then(|(_, out, _, _)| out);
        let out = owner_name
            .as_deref()
            .and_then(|name| self.outputs.get(name))
            .or_else(|| self.outputs.values().next())?;
        let name = out.name();
        let loc = out.current_location();
        let scale = out.current_scale().fractional_scale().max(0.25);
        let (phys_w, phys_h) = out
            .current_mode()
            .map(|m| (m.size.w.max(1), m.size.h.max(1)))
            .unwrap_or((1920, 1080));
        let log_w = (f64::from(phys_w) / scale).round().max(1.0) as i32;
        let log_h = (f64::from(phys_h) / scale).round().max(1.0) as i32;
        let insets = self
            .runtime
            .block_on(self.backend.output_exclusive_insets(&name));
        let usable_w = log_w
            .saturating_sub(insets.left as i32 + insets.right as i32)
            .max(1) as u32;
        let usable_h = log_h
            .saturating_sub(insets.top as i32 + insets.bottom as i32)
            .max(1) as u32;
        Some((
            WindowRect {
                x: loc.x.saturating_add(insets.left as i32),
                y: loc.y.saturating_add(insets.top as i32),
                width: usable_w,
                height: usable_h,
            },
            Some(name),
        ))
    }

    /// Return `true` when the session is not `Unlocked` according to the bridge's latest observed
    /// lock posture, used to suppress external GPU child subsurface overlays while locked.
    pub(crate) fn is_locked_for_bridge(&self) -> bool {
        self.surface_bridge.last_lock_state != Some(LockState::Unlocked)
    }

    /// Return the Shell-assigned [`TileGeometry`] for `parent_surface`, if it is a mapped
    /// external window currently placed inside a `Board` tile.
    pub(crate) fn tile_geometry_for_surface(&self, surface: &WlSurface) -> Option<TileGeometry> {
        let window_id = self.surface_to_window.get(&surface.id())?;
        self.surface_bridge.tile_geometry(window_id)
    }

    /// Export a newly committed buffer for mapped window `window_id` to the connected Shell.
    pub(crate) fn on_toplevel_surface_commit_bridge(
        &mut self,
        window_id: &str,
        surface: &WlSurface,
    ) {
        if !self.surface_bridge.shell_connected {
            return;
        }
        if self.is_shell_window(window_id) {
            self.remove_exported_window_if_needed(window_id);
            return;
        }
        self.export_window_surface_to_bridge(window_id, surface);
    }

    /// Handle live `app_id`/`title` updates so any window adopting [`SHELL_APP_ID`] is excluded.
    pub(crate) fn on_toplevel_identity_changed_bridge(&mut self, surface: &ToplevelSurface) {
        if !self.surface_bridge.shell_connected {
            return;
        }
        let wl_surface = surface.wl_surface();
        let Some(window_id) = self.surface_to_window.get(&wl_surface.id()).cloned() else {
            return;
        };
        if self.is_shell_window(&window_id) {
            self.remove_exported_window_if_needed(&window_id);
        }
    }

    /// Notify the connected Shell that external window `window_id` unmapped or was destroyed.
    pub(crate) fn on_toplevel_unmapped_bridge(&mut self, window_id: &str) {
        let was_exported = self
            .surface_bridge
            .windows
            .remove(window_id)
            .is_some_and(|st| st.exported);
        if self.surface_bridge.shell_connected && was_exported {
            self.send_bridge_msg(CompositorToShellMessage::WindowRemoved {
                window_id: window_id.to_string(),
            });
        }
        self.sync_popup_anchors_to_bridge();
    }

    fn current_lock_state(&self) -> LockState {
        self.runtime
            .block_on(self.backend.security_status())
            .map(|st| st.lock_state)
            .unwrap_or(LockState::Locked)
    }

    fn remove_exported_window_if_needed(&mut self, window_id: &str) {
        let was_exported = self
            .surface_bridge
            .windows
            .remove(window_id)
            .is_some_and(|st| st.exported);
        if was_exported {
            self.send_bridge_msg(CompositorToShellMessage::WindowRemoved {
                window_id: window_id.to_string(),
            });
        }
    }

    fn snapshot_all_external_windows_to_bridge(&mut self) {
        let mut window_ids: Vec<String> = self.mapped_toplevels.keys().cloned().collect();
        window_ids.sort();
        for window_id in window_ids {
            if self.is_shell_window(&window_id) {
                continue;
            }
            if let Some(surface) = self
                .mapped_toplevels
                .get(&window_id)
                .map(|tl| tl.wl_surface().clone())
            {
                self.export_window_surface_to_bridge(&window_id, &surface);
            }
        }
    }

    pub(crate) fn flush_pending_bridge_exports(&mut self) {
        if !self.surface_bridge.shell_connected {
            return;
        }
        if !self.flush_pending_control_msgs() {
            return;
        }
        let mut pending_ids: Vec<String> = self
            .surface_bridge
            .windows
            .iter()
            .filter(|(_, st)| st.pending_export && st.in_flight_frames.len() < MAX_IN_FLIGHT_FRAMES)
            .map(|(id, _)| id.clone())
            .collect();
        pending_ids.sort();
        for window_id in pending_ids {
            if self.is_shell_window(&window_id) {
                continue;
            }
            if let Some(surface) = self
                .mapped_toplevels
                .get(&window_id)
                .map(|tl| tl.wl_surface().clone())
            {
                self.export_window_surface_to_bridge(&window_id, &surface);
            }
        }
    }

    fn export_window_surface_to_bridge(&mut self, window_id: &str, surface: &WlSurface) {
        let Some(out_tx) = self.surface_bridge.out_tx.clone() else {
            return;
        };

        let is_locked = self.current_lock_state() != LockState::Unlocked;
        let win_state = self
            .surface_bridge
            .windows
            .entry(window_id.to_string())
            .or_default();
        if win_state.in_flight_frames.len() >= MAX_IN_FLIGHT_FRAMES {
            win_state.pending_export = true;
            return;
        }

        let seq = win_state.next_seq.saturating_add(1);
        let scale = surface_buffer_scale(surface);

        let exported = if is_locked {
            build_redacted_descriptor(window_id, seq, surface, scale).map(|d| (d, Vec::new(), None))
        } else {
            extract_surface_frame_for_export(window_id, seq, surface, scale)
        };
        let Some((desc, fds, held_buffer)) = exported else {
            self.remove_exported_window_if_needed(window_id);
            self.sync_popup_anchors_to_bridge();
            return;
        };

        let msg = CompositorToShellMessage::FrameReady(desc);
        match out_tx.try_send(OutboundBridgeMsg { msg, fds }) {
            Ok(()) => {
                win_state.next_seq = seq;
                win_state.in_flight_frames.push_back((seq, held_buffer));
                win_state.pending_export = false;
                win_state.exported = true;
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                win_state.pending_export = true;
                self.arm_outbound_drain_wake(&out_tx);
                tracing::debug!(
                    window_id,
                    seq,
                    "surface bridge outbound queue full; deferring frame"
                );
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                tracing::debug!(window_id, "surface bridge outbound channel closed");
            }
        }
    }

    fn arm_outbound_drain_wake(&self, out_tx: &mpsc::Sender<OutboundBridgeMsg>) {
        if let Some(ref wake) = self.surface_bridge.outbound_drain_wake {
            wake.store(true, Ordering::SeqCst);
            if out_tx.capacity() > 0
                && let Some(ref signal) = self.surface_bridge.loop_signal
            {
                signal.0.wakeup();
            }
        }
    }

    pub(crate) fn send_bridge_msg(&mut self, msg: CompositorToShellMessage) {
        if !self.surface_bridge.shell_connected {
            return;
        }
        match &msg {
            CompositorToShellMessage::PopupAnchor(next) => {
                self.surface_bridge.pending_control_msgs.retain(|queued| {
                    !matches!(
                        queued,
                        CompositorToShellMessage::PopupAnchor(prev) if prev.popup_id == next.popup_id
                    )
                });
            }
            CompositorToShellMessage::WindowRemoved { window_id } => {
                self.surface_bridge
                    .pending_control_msgs
                    .retain(|queued| match queued {
                        CompositorToShellMessage::PopupAnchor(prev) => {
                            &prev.parent_window_id != window_id
                        }
                        CompositorToShellMessage::WindowRemoved {
                            window_id: prev_wid,
                        } => prev_wid != window_id,
                        _ => true,
                    });
            }
            _ => {}
        }
        self.surface_bridge.pending_control_msgs.push_back(msg);
        let _ = self.flush_pending_control_msgs();
    }

    fn flush_pending_control_msgs(&mut self) -> bool {
        let Some(out_tx) = self.surface_bridge.out_tx.clone() else {
            self.surface_bridge.pending_control_msgs.clear();
            return false;
        };
        while let Some(msg) = self.surface_bridge.pending_control_msgs.pop_front() {
            match out_tx.try_send(OutboundBridgeMsg {
                msg,
                fds: Vec::new(),
            }) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(item)) => {
                    self.surface_bridge
                        .pending_control_msgs
                        .push_front(item.msg);
                    self.arm_outbound_drain_wake(&out_tx);
                    return false;
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    self.surface_bridge.pending_control_msgs.clear();
                    return false;
                }
            }
        }
        true
    }

    pub(crate) fn handle_shell_bridge_message(&mut self, msg: ShellToCompositorMessage) {
        match msg {
            ShellToCompositorMessage::Hello { .. } => {}
            ShellToCompositorMessage::SetTileGeometry {
                window_id,
                width,
                height,
                screen_x,
                screen_y,
                visible,
                direct_scanout_eligible,
            } => {
                self.handle_set_tile_geometry(
                    &window_id,
                    TileGeometry {
                        width,
                        height,
                        screen_x,
                        screen_y,
                        visible,
                        direct_scanout_eligible,
                    },
                );
            }
            ShellToCompositorMessage::ReleaseFrame { window_id, seq } => {
                self.handle_release_frame(&window_id, seq);
            }
            ShellToCompositorMessage::RouteInput(event) => {
                self.handle_routed_input(event);
            }
        }
    }

    fn handle_set_tile_geometry(&mut self, window_id: &str, tile: TileGeometry) {
        if self.is_shell_window(window_id) {
            return;
        }
        let Some(toplevel) = self.mapped_toplevels.get(window_id).cloned() else {
            return;
        };
        let prev_tile = self
            .surface_bridge
            .windows
            .entry(window_id.to_string())
            .or_default()
            .tile
            .replace(tile);

        let size_changed = self
            .last_configured
            .get(window_id)
            .is_none_or(|&(w, h, _)| w != tile.width || h != tile.height);
        if size_changed {
            let activated = self
                .last_configured
                .get(window_id)
                .is_none_or(|&(_, _, act)| act);
            toplevel.with_pending_state(|st| {
                st.size = Some(Size::from((tile.width as i32, tile.height as i32)));
            });
            toplevel.send_configure();
            self.last_configured
                .insert(window_id.to_string(), (tile.width, tile.height, activated));
        }
        if prev_tile != Some(tile) {
            self.sync_popup_anchors_to_bridge();
        }
    }

    fn handle_release_frame(&mut self, window_id: &str, seq: u64) {
        let should_reexport = if let Some(win_state) =
            self.surface_bridge.windows.get_mut(window_id)
        {
            win_state
                .in_flight_frames
                .retain(|(in_flight, _)| *in_flight != seq);
            if win_state.pending_export && win_state.in_flight_frames.len() < MAX_IN_FLIGHT_FRAMES {
                win_state.pending_export = false;
                true
            } else {
                false
            }
        } else {
            false
        };
        if should_reexport
            && let Some(surface) = self
                .mapped_toplevels
                .get(window_id)
                .map(|tl| tl.wl_surface().clone())
        {
            self.export_window_surface_to_bridge(window_id, &surface);
        }
    }
}
