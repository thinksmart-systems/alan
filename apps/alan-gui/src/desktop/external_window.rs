//! Cross-platform `Target::ExternalWindow(win_id)` Texture-in-Tile state, async
//! `SurfaceBridgeStream` client, and `Board` tile synchronization (`ADR-0076`).
//!
//! On Linux under `alan-comp`, connects to the Shell-only `0600` Unix socket
//! `$XDG_RUNTIME_DIR/alan/sys/sys-surface-bridge.sock`, receives live `DMA-BUF` / `wl_shm`
//! [`SurfaceFrameDescriptor`] frames + [`std::os::fd::OwnedFd`]s, dispatches `SetTileGeometry`,
//! `ReleaseFrame`, and `RouteInput` back to `alan-comp`, and renders each external window inside
//! `Board` via the registered `"alan/external-window"` [`nsh_platform_linux::NativeComponent`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
#[cfg(unix)]
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use alan_ap::surface_bridge::{
    CompositorToShellMessage, MAX_SURFACE_DIMENSION, PopupSurfaceState, RoutedInputEvent,
    SURFACE_BRIDGE_PROTOCOL_VERSION, SURFACE_BRIDGE_SOCKET_NAME, ShellToCompositorMessage,
    SurfaceFrameDescriptor, WindowRect,
};
#[cfg(unix)]
use alan_ap::surface_bridge::{SurfaceBridgeError, SurfaceBridgeStream};
use nsh_core::prelude::*;
use tokio::sync::{Notify, mpsc, watch};

use crate::components::*;
use crate::state::Store;

use super::Target;
use super::layout::Id;

/// Registered NSH native component name hosting live Linux external-window textures.
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "registered by Linux GTK NativeComponent")
)]
pub(crate) const NATIVE_COMPONENT_NAME: &str = "alan/external-window";

const ENV_ALAN_SYSFS_DIR: &str = "ALAN_SYSFS_DIR";
const SYS_WIN_SOCKET_NAME: &str = "sys-win.sock";
const SYS_WIN_MOUNT_PATH: &str = "/mnt/sys/win";
const OUTBOUND_QUEUE_CAPACITY: usize = 256;

/// Minimal subset of `/mnt/sys/win/windows/<id>/meta.json` used to enrich tile titles.
#[cfg(unix)]
#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct SysWinMeta {
    pub id: String,
    #[serde(default)]
    pub app_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub focused: bool,
}

/// Metadata tracked for one live external Wayland window hosted inside `Board`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExternalWindowEntry {
    pub window_id: String,
    pub app_id: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub focused: bool,
    pub privacy_redacted: bool,
    pub last_seq: Option<u64>,
}

/// Latest unconsumed frame descriptor + accompanying file descriptors for one window.
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "consumed by Linux GTK NativeComponent and cross-platform unit tests"
    )
)]
pub(crate) struct IncomingSurfaceFrame {
    pub descriptor: SurfaceFrameDescriptor,
    #[cfg(unix)]
    pub fds: Vec<OwnedFd>,
}

/// Callback invoked whenever a new frame arrives for `window_id` (used by Linux GTK widgets).
pub(crate) type FrameWakeHook = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
struct HubState {
    connected: bool,
    compositor: Option<String>,
    bridge_socket_dir: Option<PathBuf>,
    windows: BTreeMap<String, ExternalWindowEntry>,
    dismissed_windows: HashSet<String>,
    popups: HashMap<String, PopupSurfaceState>,
    pending_frames: HashMap<String, IncomingSurfaceFrame>,
    pending_releases: HashMap<String, BTreeSet<u64>>,
    frame_versions: HashMap<String, u64>,
    outbound_tx: Option<mpsc::Sender<ShellToCompositorMessage>>,
    wake_hooks: HashMap<u64, FrameWakeHook>,
    next_hook_id: u64,
}

/// Process-local shared registry connecting the background `SurfaceBridgeStream` worker,
/// the reactive `Board` UI, and Linux `NativeComponent` texture hosts.
pub(crate) struct ExternalWindowHub {
    state: Mutex<HubState>,
    sync_tx: watch::Sender<u64>,
    release_notify: Arc<Notify>,
}

impl ExternalWindowHub {
    /// Construct an isolated hub (used by tests and the process singleton).
    pub(crate) fn new() -> Self {
        let (sync_tx, _) = watch::channel(0u64);
        Self {
            state: Mutex::new(HubState::default()),
            sync_tx,
            release_notify: Arc::new(Notify::new()),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn bump_sync(&self) {
        self.sync_tx.send_modify(|rev| *rev = rev.wrapping_add(1));
    }

    /// Subscribe to window list, metadata, or connection state transitions.
    pub(crate) fn subscribe_sync(&self) -> watch::Receiver<u64> {
        self.sync_tx.subscribe()
    }

    /// Register a frame-arrival wake callback (returns an opaque token for removal).
    #[cfg_attr(
        not(target_os = "linux"),
        allow(dead_code, reason = "used by Linux GTK NativeComponent")
    )]
    pub(crate) fn register_frame_wake(&self, hook: FrameWakeHook) -> u64 {
        let mut st = self.lock_state();
        let id = st.next_hook_id.wrapping_add(1).max(1);
        st.next_hook_id = id;
        st.wake_hooks.insert(id, hook);
        id
    }

    /// Remove a previously registered frame-arrival wake callback.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(dead_code, reason = "used by Linux GTK NativeComponent")
    )]
    pub(crate) fn unregister_frame_wake(&self, hook_id: u64) {
        self.lock_state().wake_hooks.remove(&hook_id);
    }

    fn notify_frame_hooks(&self, window_id: &str) {
        let hooks: Vec<FrameWakeHook> = self.lock_state().wake_hooks.values().cloned().collect();
        for hook in hooks {
            hook(window_id);
        }
    }

    /// Whether the Shell currently has a live authenticated `SurfaceBridgeStream`.
    #[cfg(test)]
    pub(crate) fn is_connected(&self) -> bool {
        self.lock_state().connected
    }

    /// Snapshot active top-layer `xdg_popup` anchors for `window_id`.
    #[cfg(test)]
    pub(crate) fn popups_for_window(&self, window_id: &str) -> Vec<PopupSurfaceState> {
        self.lock_state()
            .popups
            .values()
            .filter(|p| p.parent_window_id == window_id)
            .cloned()
            .collect()
    }

    /// Snapshot all non-dismissed external Wayland windows in deterministic order for `Board`.
    pub(crate) fn visible_window_entries(&self) -> Vec<ExternalWindowEntry> {
        let st = self.lock_state();
        st.windows
            .values()
            .filter(|e| !st.dismissed_windows.contains(&e.window_id))
            .cloned()
            .collect()
    }

    /// Lookup metadata for one external window by ID.
    pub(crate) fn window_entry(&self, window_id: &str) -> Option<ExternalWindowEntry> {
        self.lock_state().windows.get(window_id).cloned()
    }

    /// Current monotonic frame version for `window_id`.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "bound as Linux NativeComponent prop and verified in cross-platform tests"
        )
    )]
    pub(crate) fn frame_version(&self, window_id: &str) -> u64 {
        self.lock_state()
            .frame_versions
            .get(window_id)
            .copied()
            .unwrap_or(0)
    }

    /// Take the latest pending frame (and its `OwnedFd`s) for `window_id` for rendering.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "consumed by Linux GTK NativeComponent and cross-platform unit tests"
        )
    )]
    pub(crate) fn take_pending_frame(&self, window_id: &str) -> Option<IncomingSurfaceFrame> {
        self.lock_state().pending_frames.remove(window_id)
    }

    /// Enqueue a `ShellToCompositorMessage` onto the active bridge connection (non-blocking).
    pub(crate) fn send_message(&self, msg: ShellToCompositorMessage) -> bool {
        let tx = self.lock_state().outbound_tx.clone();
        match tx {
            Some(tx) => tx.try_send(msg).is_ok(),
            None => false,
        }
    }

    /// Acknowledge and release exact frame `seq` for `window_id`.
    ///
    /// Stored in a dedicated per-window `BTreeSet<u64>` drained ahead of `outbound_rx` so bursty
    /// pointer/input traffic can never drop a `ReleaseFrame` acknowledgement or leave an
    /// out-of-order DMA-BUF `wl_buffer` pinned in `alan-comp`.
    pub(crate) fn send_release_frame(&self, window_id: impl Into<String>, seq: u64) -> bool {
        let window_id = window_id.into();
        let queued = {
            let mut st = self.lock_state();
            if !st.connected {
                false
            } else {
                st.pending_releases
                    .entry(window_id)
                    .or_default()
                    .insert(seq);
                true
            }
        };
        if queued {
            self.release_notify.notify_one();
        }
        queued
    }

    #[cfg(unix)]
    fn has_pending_release(&self) -> bool {
        self.lock_state()
            .pending_releases
            .values()
            .any(|seqs| !seqs.is_empty())
    }

    #[cfg(unix)]
    fn take_pending_release(&self) -> Option<(String, u64)> {
        let mut st = self.lock_state();
        let wid = st
            .pending_releases
            .iter()
            .find_map(|(k, seqs)| (!seqs.is_empty()).then(|| k.clone()))?;
        let seqs = st.pending_releases.get_mut(&wid)?;
        let seq = seqs.pop_first()?;
        if seqs.is_empty() {
            st.pending_releases.remove(&wid);
        }
        Some((wid, seq))
    }

    /// Record explicit user dismissal of `window_id` so subsequent `FrameReady` ticks never
    /// recreate its `Board` tile, immediately release any unconsumed pending frame, and return
    /// the `/mnt/sys/*` socket directory so callers can forward `"close"` over `sys-win.sock`.
    pub(crate) fn dismiss_window(&self, window_id: &str) -> Option<PathBuf> {
        let (pending_seq, socket_dir) = {
            let mut st = self.lock_state();
            st.dismissed_windows.insert(window_id.to_string());
            let seq = st
                .pending_frames
                .remove(window_id)
                .map(|frame| frame.descriptor.seq);
            let dir = st
                .bridge_socket_dir
                .clone()
                .or_else(resolve_sysfs_socket_dir);
            (seq, dir)
        };
        if let Some(seq) = pending_seq {
            let _ = self.send_release_frame(window_id, seq);
        }
        self.bump_sync();
        socket_dir
    }

    /// Synchronize a `Board` tile's logical dimensions, screen origin, and Direct Scanout eligibility.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "called by Linux NativeComponent layout callback and cross-platform tests"
        )
    )]
    pub(crate) fn send_tile_geometry(
        &self,
        window_id: impl Into<String>,
        rect: WindowRect,
        visible: bool,
        direct_scanout_eligible: bool,
    ) -> bool {
        let width = rect.width.clamp(1, MAX_SURFACE_DIMENSION);
        let height = rect.height.clamp(1, MAX_SURFACE_DIMENSION);
        self.send_message(ShellToCompositorMessage::SetTileGeometry {
            window_id: window_id.into(),
            width,
            height,
            screen_x: rect.x,
            screen_y: rect.y,
            visible,
            direct_scanout_eligible,
        })
    }

    /// Route pointer, keyboard, scroll, or IME input to the target external window.
    pub(crate) fn send_input(&self, event: RoutedInputEvent) -> bool {
        self.send_message(ShellToCompositorMessage::RouteInput(event))
    }

    /// Apply metadata refreshed from `/mnt/sys/win` (`app_id`, `title`, `focused`).
    #[cfg(unix)]
    pub(crate) fn apply_window_metadata(&self, metas: &[SysWinMeta]) {
        let mut changed = false;
        {
            let mut st = self.lock_state();
            for meta in metas {
                if let Some(entry) = st.windows.get_mut(&meta.id)
                    && (entry.app_id != meta.app_id
                        || entry.title != meta.title
                        || entry.focused != meta.focused)
                {
                    entry.app_id = meta.app_id.clone();
                    entry.title = meta.title.clone();
                    entry.focused = meta.focused;
                    changed = true;
                }
            }
        }
        if changed {
            self.bump_sync();
        }
    }

    fn set_connected(
        &self,
        compositor: String,
        bridge_socket_dir: Option<PathBuf>,
        outbound_tx: mpsc::Sender<ShellToCompositorMessage>,
    ) {
        {
            let mut st = self.lock_state();
            st.connected = true;
            st.compositor = Some(compositor);
            st.bridge_socket_dir = bridge_socket_dir;
            st.outbound_tx = Some(outbound_tx);
        }
        self.bump_sync();
    }

    fn set_disconnected(&self) {
        {
            let mut st = self.lock_state();
            st.connected = false;
            st.compositor = None;
            st.bridge_socket_dir = None;
            st.outbound_tx = None;
            st.windows.clear();
            st.dismissed_windows.clear();
            st.popups.clear();
            st.pending_frames.clear();
            st.pending_releases.clear();
            st.frame_versions.clear();
        }
        self.bump_sync();
    }

    #[cfg(unix)]
    fn handle_compositor_message(&self, msg: CompositorToShellMessage, fds: Vec<OwnedFd>) {
        match msg {
            CompositorToShellMessage::HelloAck { compositor, .. } => {
                self.lock_state().compositor = Some(compositor);
                self.bump_sync();
            }
            CompositorToShellMessage::FrameReady(desc) => {
                let window_id = desc.window_id.clone();
                let seq = desc.seq;
                let (logical_w, logical_h) = desc
                    .content_rect
                    .map_or((desc.width, desc.height), |rect| (rect.width, rect.height));
                let superseded_seq: Option<u64>;
                let is_dismissed: bool;
                {
                    let mut st = self.lock_state();
                    is_dismissed = st.dismissed_windows.contains(&window_id);
                    let entry = st.windows.entry(window_id.clone()).or_insert_with(|| {
                        ExternalWindowEntry {
                            window_id: window_id.clone(),
                            app_id: String::new(),
                            title: String::new(),
                            width: logical_w,
                            height: logical_h,
                            focused: false,
                            privacy_redacted: desc.privacy_redacted,
                            last_seq: Some(seq),
                        }
                    });
                    entry.width = logical_w;
                    entry.height = logical_h;
                    entry.privacy_redacted = desc.privacy_redacted;
                    entry.last_seq = Some(seq);

                    if is_dismissed {
                        drop(fds);
                        superseded_seq = Some(seq);
                    } else {
                        superseded_seq = st
                            .pending_frames
                            .insert(
                                window_id.clone(),
                                IncomingSurfaceFrame {
                                    descriptor: desc,
                                    fds,
                                },
                            )
                            .map(|old| old.descriptor.seq);
                        let ver = st.frame_versions.entry(window_id.clone()).or_insert(0);
                        *ver = ver.wrapping_add(1);
                    }
                }
                if let Some(release_seq) = superseded_seq {
                    let _ = self.send_release_frame(window_id.clone(), release_seq);
                }
                if !is_dismissed {
                    self.notify_frame_hooks(&window_id);
                    // Bump sync so NSH prop `frameSeq` propagates even without Linux hooks.
                    self.bump_sync();
                }
            }
            CompositorToShellMessage::WindowRemoved { window_id } => {
                {
                    let mut st = self.lock_state();
                    st.windows.remove(&window_id);
                    st.dismissed_windows.remove(&window_id);
                    st.pending_frames.remove(&window_id);
                    st.pending_releases.remove(&window_id);
                    st.frame_versions.remove(&window_id);
                    st.popups.retain(|_, p| p.parent_window_id != window_id);
                }
                self.notify_frame_hooks(&window_id);
                self.bump_sync();
            }
            CompositorToShellMessage::PopupAnchor(popup) => {
                let mut st = self.lock_state();
                if popup.visible {
                    st.popups.insert(popup.popup_id.clone(), popup);
                } else {
                    st.popups.remove(&popup.popup_id);
                }
            }
        }
    }
}

static GLOBAL_HUB: OnceLock<Arc<ExternalWindowHub>> = OnceLock::new();

/// Process-wide singleton [`ExternalWindowHub`].
pub(crate) fn hub() -> Arc<ExternalWindowHub> {
    Arc::clone(GLOBAL_HUB.get_or_init(|| Arc::new(ExternalWindowHub::new())))
}

/// Resolve the AlanOS `/mnt/sys/*` runtime socket directory (`$ALAN_SYSFS_DIR` or `$XDG_RUNTIME_DIR/alan/sys`).
pub(crate) fn resolve_sysfs_socket_dir() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os(ENV_ALAN_SYSFS_DIR)
        && !raw.is_empty()
    {
        return Some(PathBuf::from(raw));
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    if runtime.is_empty() {
        return None;
    }
    Some(PathBuf::from(runtime).join("alan").join("sys"))
}

/// Resolve `$XDG_RUNTIME_DIR/alan/sys/sys-surface-bridge.sock` when present (or when `ALAN_SYSFS_DIR` is set).
pub(crate) fn resolve_surface_bridge_socket_path() -> Option<PathBuf> {
    let dir = resolve_sysfs_socket_dir()?;
    let path = dir.join(SURFACE_BRIDGE_SOCKET_NAME);
    if path.exists() || std::env::var_os(ENV_ALAN_SYSFS_DIR).is_some_and(|v| !v.is_empty()) {
        Some(path)
    } else {
        None
    }
}

/// Async client managing a single `SurfaceBridgeStream` session and auto-reconnect loop.
#[cfg(unix)]
pub(crate) struct ExternalWindowClient;

#[cfg(unix)]
impl ExternalWindowClient {
    /// Connect once to `bridge_path`, complete the `Hello` / `HelloAck` handshake, and pump
    /// inbound compositor frames + outbound Shell commands until disconnect or shutdown.
    pub(crate) async fn connect_and_run_once(
        bridge_path: &Path,
        hub: Arc<ExternalWindowHub>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> Result<(), SurfaceBridgeError> {
        let stream = SurfaceBridgeStream::connect(bridge_path).await?;
        let hello = ShellToCompositorMessage::Hello {
            protocol_version: SURFACE_BRIDGE_PROTOCOL_VERSION,
            shell_name: "alan-gui".to_string(),
        };
        stream.send_shell_message(&hello).await?;

        let (ack, ack_fds) = stream.recv_compositor_message().await?;
        if !ack_fds.is_empty() {
            return Err(SurfaceBridgeError::FdCountMismatch {
                expected: 0,
                actual: ack_fds.len(),
            });
        }
        let compositor = match ack {
            CompositorToShellMessage::HelloAck {
                protocol_version,
                compositor,
            } => {
                if protocol_version != SURFACE_BRIDGE_PROTOCOL_VERSION {
                    return Err(SurfaceBridgeError::UnsupportedProtocolVersion {
                        expected: SURFACE_BRIDGE_PROTOCOL_VERSION,
                        actual: protocol_version,
                    });
                }
                compositor
            }
            other => {
                return Err(SurfaceBridgeError::InvalidMessage(format!(
                    "expected hello_ack from compositor, got {other:?}"
                )));
            }
        };

        let (outbound_tx, mut outbound_rx) =
            mpsc::channel::<ShellToCompositorMessage>(OUTBOUND_QUEUE_CAPACITY);
        hub.set_connected(
            compositor,
            bridge_path.parent().map(Path::to_path_buf),
            outbound_tx,
        );

        // Run inbound receive and outbound send as two independent full-duplex loops sharing
        // `Arc<SurfaceBridgeStream>` so outbound commands never cancel an in-flight mid-frame
        // `recv_compositor_message()` (which would poison the receive direction fail-closed).
        let stream = Arc::new(stream);
        let inbound_stream = Arc::clone(&stream);
        let inbound_hub = Arc::clone(&hub);
        let inbound_bridge_path = bridge_path.to_path_buf();
        let inbound_loop = async move {
            loop {
                match inbound_stream.recv_compositor_message().await {
                    Ok((msg, fds)) => {
                        let new_wid = match &msg {
                            CompositorToShellMessage::FrameReady(desc)
                                if inbound_hub.window_entry(&desc.window_id).is_none() =>
                            {
                                Some(desc.window_id.clone())
                            }
                            _ => None,
                        };
                        inbound_hub.handle_compositor_message(msg, fds);
                        if let Some(wid) = new_wid
                            && let Some(win_sock) = inbound_bridge_path
                                .parent()
                                .map(|dir| dir.join(SYS_WIN_SOCKET_NAME))
                                .filter(|p| p.exists())
                        {
                            let hub_clone = Arc::clone(&inbound_hub);
                            tokio::spawn(async move {
                                if let Some(meta) = fetch_sys_win_meta(&win_sock, &wid).await {
                                    hub_clone.apply_window_metadata(&[meta]);
                                }
                            });
                        }
                    }
                    Err(SurfaceBridgeError::Closed) => return Ok(()),
                    Err(err) => return Err(err),
                }
            }
        };

        let outbound_stream = Arc::clone(&stream);
        let outbound_hub = Arc::clone(&hub);
        let release_notify = Arc::clone(&outbound_hub.release_notify);
        let outbound_loop = async move {
            loop {
                while let Some((window_id, seq)) = outbound_hub.take_pending_release() {
                    outbound_stream
                        .send_shell_message(&ShellToCompositorMessage::ReleaseFrame {
                            window_id,
                            seq,
                        })
                        .await?;
                }
                let notified = release_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if outbound_hub.has_pending_release() {
                    continue;
                }
                tokio::select! {
                    biased;
                    () = &mut notified => continue,
                    maybe_msg = outbound_rx.recv() => match maybe_msg {
                        Some(msg) => outbound_stream.send_shell_message(&msg).await?,
                        None => return Ok(()),
                    },
                }
            }
        };

        let shutdown_wait = async move {
            while !*shutdown_rx.borrow() {
                if shutdown_rx.changed().await.is_err() {
                    break;
                }
            }
        };

        let result = tokio::select! {
            biased;
            () = shutdown_wait => Ok(()),
            res = inbound_loop => res,
            res = outbound_loop => res,
        };

        hub.set_disconnected();
        result
    }

    /// Run a resilient auto-reconnect loop against `bridge_path` until `shutdown_rx` signals `true`.
    pub(crate) async fn run_reconnect_loop(
        bridge_path: PathBuf,
        hub: Arc<ExternalWindowHub>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) {
        let mut backoff = Duration::from_millis(150);
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            match Self::connect_and_run_once(&bridge_path, Arc::clone(&hub), shutdown_rx.clone())
                .await
            {
                Ok(()) => {
                    backoff = Duration::from_millis(150);
                }
                Err(err) => {
                    tracing::debug!(
                        path = %bridge_path.display(),
                        %err,
                        "surface bridge disconnected; retrying"
                    );
                }
            }
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(backoff) => {
                    backoff = (backoff * 2).min(Duration::from_secs(2));
                }
            }
        }
    }
}

/// Fetch `/mnt/sys/win/windows/<window_id>/meta.json` over `sys-win.sock` to enrich tile titles.
#[cfg(unix)]
async fn fetch_sys_win_meta(win_sock: &Path, window_id: &str) -> Option<SysWinMeta> {
    use alan_ap::{Fid, FileServer, ImportedFileServer, OpenMode};
    use tokio::io::BufReader;
    use tokio::net::UnixStream;

    let (read_half, write_half) = UnixStream::connect(win_sock).await.ok()?.into_split();
    let client = ImportedFileServer::new(BufReader::new(read_half), write_half);
    let fid = Fid::fresh();
    let names = vec![
        "windows".to_string(),
        window_id.to_string(),
        "meta.json".to_string(),
    ];
    client.walk(Fid::ROOT, fid, &names).await.ok()?;
    if client.open(fid, OpenMode::Read).await.is_err() {
        let _ = client.clunk(fid).await;
        return None;
    }
    let mut raw = Vec::new();
    let mut offset = 0u64;
    loop {
        match client.read(fid, offset, 8192).await {
            Ok(chunk) if chunk.is_empty() => break,
            Ok(chunk) if raw.len().saturating_add(chunk.len()) <= 64 * 1024 => {
                offset = offset.saturating_add(chunk.len() as u64);
                raw.extend_from_slice(&chunk);
            }
            _ => {
                let _ = client.clunk(fid).await;
                return None;
            }
        }
    }
    let _ = client.clunk(fid).await;
    serde_json::from_slice(&raw).ok()
}

/// Write `"close"` to `/mnt/sys/win/windows/<window_id>/ctl` over `sys-win.sock` (commit-on-clunk).
#[cfg(unix)]
pub(crate) async fn write_sys_win_close(win_sock: &Path, window_id: &str) -> bool {
    use alan_ap::{Fid, FileServer, ImportedFileServer, OpenMode};
    use tokio::io::BufReader;
    use tokio::net::UnixStream;

    let Ok(stream) = UnixStream::connect(win_sock).await else {
        return false;
    };
    let (read_half, write_half) = stream.into_split();
    let client = ImportedFileServer::new(BufReader::new(read_half), write_half);
    let fid = Fid::fresh();
    let names = vec![
        "windows".to_string(),
        window_id.to_string(),
        "ctl".to_string(),
    ];
    if client.walk(Fid::ROOT, fid, &names).await.is_err() {
        return false;
    }
    let wrote = client.open(fid, OpenMode::Write).await.is_ok()
        && client.write(fid, 0, b"close").await.is_ok();
    client.clunk(fid).await.is_ok() && wrote
}

/// Dismiss an external window tile in `Board` and ask `alan-comp` to close it via `/mnt/sys/win`.
pub(super) fn dismiss_window(window_id: &str) {
    let dir = hub().dismiss_window(window_id);
    #[cfg(unix)]
    if let Some(win_sock) = dir
        .map(|d| d.join(SYS_WIN_SOCKET_NAME))
        .filter(|p| p.exists())
    {
        let wid = window_id.to_string();
        crate::state::spawn_detached(async move {
            let _ = write_sys_win_close(&win_sock, &wid).await;
        });
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Start the surface-bridge background monitor when `sys-surface-bridge.sock` (or `ALAN_SYSFS_DIR`)
/// is present on Unix.
#[cfg(unix)]
fn start_background_bridge_worker() {
    static STARTED: OnceLock<()> = OnceLock::new();
    let Some(bridge_path) = resolve_surface_bridge_socket_path() else {
        return;
    };
    if STARTED.set(()).is_err() {
        return;
    }
    let hub_ref = hub();
    let _ = std::thread::Builder::new()
        .name("alan-surface-bridge".to_string())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                tracing::warn!("failed to create tokio runtime for surface bridge worker");
                return;
            };
            let (_tx, rx) = watch::channel(false);
            rt.block_on(ExternalWindowClient::run_reconnect_loop(
                bridge_path,
                hub_ref,
                rx,
            ));
        });
}

#[cfg(not(unix))]
fn start_background_bridge_worker() {}

/// Install the external-window synchronization bridge onto the `Board` store.
pub(super) fn install(store: Store) {
    start_background_bridge_worker();
    let hub_ref = hub();
    let mut rx = hub_ref.subscribe_sync();
    crate::state::spawn_detached(async move {
        sync_board_tiles(store, &hub_ref);
        while rx.changed().await.is_ok() {
            sync_board_tiles(store, &hub_ref);
        }
    });
}

/// Reconcile `Board` `Target::ExternalWindow` tiles with `ExternalWindowHub`'s live window set.
pub(crate) fn sync_board_tiles(store: Store, hub_ref: &ExternalWindowHub) {
    let entries = hub_ref.visible_window_entries();
    let live_ids: std::collections::HashSet<&str> =
        entries.iter().map(|e| e.window_id.as_str()).collect();
    let d = store.desktop;

    d.board.update(|b| {
        // Dismiss any external window tiles that have been unmapped by the compositor.
        let stale: Vec<Id> = b
            .tiles
            .iter()
            .filter_map(|t| match &t.target {
                Target::ExternalWindow(wid) if !live_ids.contains(wid.as_str()) => Some(t.id),
                _ => None,
            })
            .collect();
        for id in stale {
            b.dismiss(id, true);
        }

        // Open new external windows on the horizontal strip without disrupting an active Agent.
        let prev_active = b.active;
        for entry in &entries {
            let target = Target::ExternalWindow(entry.window_id.clone());
            if !b.tiles.iter().any(|t| t.target == target) {
                b.open(target, false);
            }
        }
        if let Some(prev) = prev_active
            && b.tile(prev).is_some()
        {
            b.active = Some(prev);
        }
    });
    d.external_rev.update(|rev| *rev = rev.wrapping_add(1));
}

/// Display title for a `Target::ExternalWindow` tile header.
pub(super) fn tile_title(window_id: &str) -> String {
    match hub().window_entry(window_id) {
        Some(entry) if !entry.title.is_empty() => entry.title,
        Some(entry) if !entry.app_id.is_empty() => entry.app_id,
        _ => format!("Window {window_id}"),
    }
}

/// Short app label / subtitle for a `Target::ExternalWindow` tile header.
pub(super) fn tile_app_id(window_id: &str) -> String {
    match hub().window_entry(window_id) {
        Some(entry) if !entry.app_id.is_empty() => entry.app_id,
        _ => SYS_WIN_MOUNT_PATH.to_string(),
    }
}

/// Notify `alan-comp` when keyboard focus enters a `Target::ExternalWindow` tile.
pub(super) fn on_tile_focus(window_id: &str) {
    let _ = hub().send_input(RoutedInputEvent::KeyboardFocus {
        window_id: Some(window_id.to_string()),
    });
}

/// Build the `nsh_core::element::NativeView` hosting `"alan/external-window"` with reactive props
/// and layout geometry reporting back to `alan-comp`.
#[cfg(any(target_os = "linux", test))]
pub(super) fn build_native_element(
    store: Store,
    id: Id,
    window_id: String,
) -> nsh_core::element::NativeView {
    let wid_prop = window_id.clone();
    let wid_seq = window_id.clone();
    let wid_geom = window_id;
    let d = store.desktop;
    nsh_core::element::native(NATIVE_COMPONENT_NAME)
        .flex_1()
        .w_full()
        .h_full()
        .focusable(true)
        .prop("windowId", move || serde_json::json!(wid_prop))
        .prop("frameSeq", move || {
            let _ = d.external_rev.get();
            serde_json::json!(hub().frame_version(&wid_seq))
        })
        .on_layout(move |bounds: &Bounds<Points>| {
            let w = bounds.size.width.0.round().max(1.0) as u32;
            let h = bounds.size.height.0.round().max(1.0) as u32;
            let x = bounds.origin.x.0.round() as i32;
            let y = bounds.origin.y.0.round() as i32;
            let direct_scanout = d.board.with_untracked(|b| {
                b.active == Some(id) && b.tile(id).is_some_and(|t| t.restore_left.is_some())
            });
            let _ = hub().send_tile_geometry(
                wid_geom.clone(),
                WindowRect {
                    x,
                    y,
                    width: w,
                    height: h,
                },
                true,
                direct_scanout,
            );
        })
}

/// Render a `Target::ExternalWindow(window_id)` tile body inside `Board`.
pub(super) fn render(store: Store, id: Id, window_id: String) -> View {
    let container = column()
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .w_full()
        .h_full()
        .bg(ink::window);

    #[cfg(target_os = "linux")]
    {
        container.child(build_native_element(store, id, window_id))
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = id;
        let d = store.desktop;
        let wid_info = window_id.clone();
        container.child(
            column()
                .flex_1()
                .w_full()
                .h_full()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .bg(ink::window)
                .child(body(move || {
                    let _ = d.external_rev.get();
                    tile_title(&wid_info)
                }))
                .child(
                    caption(move || {
                        let _ = d.external_rev.get();
                        match hub().window_entry(&window_id) {
                            Some(e) if e.privacy_redacted => "Privacy Shield active".to_string(),
                            Some(e) => format!(
                                "{} · {}×{}",
                                if e.app_id.is_empty() {
                                    "Wayland"
                                } else {
                                    e.app_id.as_str()
                                },
                                e.width,
                                e.height
                            ),
                            None => format!("Waiting for compositor surface ({window_id})"),
                        }
                    })
                    .text_color(ink::muted),
                ),
        )
    }
}
