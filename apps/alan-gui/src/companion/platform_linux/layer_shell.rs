//! Pure-Rust Wayland `zwlr-layer-shell-v1` click-through presence overlay controller.
//!
//! Creates a top-most `Layer::Overlay` surface with `KeyboardInteractivity::None` and an empty
//! `wl_region` input region (100% click-through at the Wayland protocol layer), drawing into a
//! `memfd_create` SHM buffer populated by [`super::overlay_shm::render_overlay_frame`]. Zero C
//! `gtk4-layer-shell` bindings are linked.

use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::mpsc;
use std::thread::JoinHandle;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry;
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{
    Layer, ZwlrLayerShellV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1,
};

use super::super::{OverlayAckCallback, OverlayRenderSpec};
use super::LinuxCompanionOverlay;
use super::overlay_shm::render_overlay_frame;

const OVERLAY_NAMESPACE: &str = "alan-companion-overlay";

enum OverlayCmd {
    Sync {
        spec: OverlayRenderSpec,
        on_ack: Option<OverlayAckCallback>,
    },
    HideAndClose,
    Shutdown,
}

struct WakeSender {
    write_fd: OwnedFd,
}

impl WakeSender {
    fn new_pair() -> std::io::Result<(Self, OwnedFd)> {
        let mut fds = [-1i32; 2];
        // SAFETY: `fds` is a valid 2-element `i32` array; `pipe2` initializes both descriptors
        // with `O_CLOEXEC | O_NONBLOCK` on success (`rc == 0`).
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: Both descriptors were freshly created by `pipe2` above and are uniquely owned.
        let (read_fd, write_fd) =
            unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        Ok((Self { write_fd }, read_fd))
    }

    fn wake(&self) {
        let byte = 1u8;
        // SAFETY: `write_fd` is a valid non-blocking pipe write end; writing 1 byte wakes `poll`.
        let _ = unsafe { libc::write(self.write_fd.as_raw_fd(), (&raw const byte).cast(), 1) };
    }
}

struct ActiveFrame {
    pool: WlShmPool,
    buffer: WlBuffer,
    _file: File,
}

impl Drop for ActiveFrame {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
    }
}

struct LayerState {
    compositor: WlCompositor,
    shm: WlShm,
    layer_shell: ZwlrLayerShellV1,
    wl_surface: Option<WlSurface>,
    layer_surface: Option<ZwlrLayerSurfaceV1>,
    active_frame: Option<ActiveFrame>,
    configured_size: Option<(u32, u32)>,
    current_spec: OverlayRenderSpec,
    frame_seq: u64,
    pending_frame_cb: Option<(u64, WlCallback)>,
    pending_ack: Option<OverlayAckCallback>,
}

impl LayerState {
    fn teardown_surface(&mut self, displayed_ack: bool) {
        self.pending_frame_cb = None;
        self.active_frame = None;
        if let Some(ls) = self.layer_surface.take() {
            ls.destroy();
        }
        if let Some(surf) = self.wl_surface.take() {
            surf.destroy();
        }
        self.configured_size = None;
        if let Some(cb) = self.pending_ack.take() {
            cb(displayed_ack, None);
        }
    }

    fn ensure_surface(&mut self, qh: &QueueHandle<Self>) {
        if self.wl_surface.is_some() && self.layer_surface.is_some() {
            return;
        }
        let wl_surface = self.compositor.create_surface(qh, ());
        // Empty input region guarantees 100% click-through at the Wayland compositor boundary.
        let empty_region = self.compositor.create_region(qh, ());
        wl_surface.set_input_region(Some(&empty_region));
        empty_region.destroy();

        let layer_surface = self.layer_shell.get_layer_surface(
            &wl_surface,
            None,
            Layer::Overlay,
            OVERLAY_NAMESPACE.to_string(),
            qh,
            (),
        );
        layer_surface.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer_surface.set_size(0, 0);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        wl_surface.commit();

        self.wl_surface = Some(wl_surface);
        self.layer_surface = Some(layer_surface);
        self.configured_size = None;
    }

    fn commit_frame(&mut self, width: u32, height: u32, qh: &QueueHandle<Self>) -> bool {
        let Some(wl_surface) = self.wl_surface.as_ref() else {
            return false;
        };
        let Some(rendered) = render_overlay_frame(width, height, &self.current_spec) else {
            return false;
        };
        let Ok(file) = create_shm_file(&rendered.pixels) else {
            return false;
        };
        let Ok(byte_len) = i32::try_from(rendered.pixels.len()) else {
            return false;
        };
        let Ok(w_i32) = i32::try_from(rendered.width) else {
            return false;
        };
        let Ok(h_i32) = i32::try_from(rendered.height) else {
            return false;
        };
        let Ok(stride_i32) = i32::try_from(rendered.stride) else {
            return false;
        };
        let pool = self.shm.create_pool(file.as_fd(), byte_len, qh, ());
        let buffer = pool.create_buffer(0, w_i32, h_i32, stride_i32, Format::Argb8888, qh, ());
        // Request a compositor `wl_surface.frame` callback before committing so `pending_ack`
        // only resolves `displayed: true` once the compositor actually presents this frame.
        self.frame_seq = self.frame_seq.saturating_add(1);
        let seq = self.frame_seq;
        let frame_cb = wl_surface.frame(qh, seq);
        self.pending_frame_cb = Some((seq, frame_cb));
        wl_surface.attach(Some(&buffer), 0, 0);
        wl_surface.damage(0, 0, w_i32, h_i32);
        wl_surface.commit();
        self.active_frame = Some(ActiveFrame {
            pool,
            buffer,
            _file: file,
        });
        true
    }
}

impl Dispatch<WlCallback, u64> for LayerState {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        cb_seq: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_callback::Event::Done { .. })
            && state
                .pending_frame_cb
                .as_ref()
                .is_some_and(|(seq, _)| seq == cb_seq)
        {
            state.pending_frame_cb = None;
            if let Some(cb) = state.pending_ack.take() {
                let displayed = state.current_spec.visible
                    && state.current_spec.click_through
                    && !state.current_spec.suspended_for_secure_input;
                cb(displayed, None);
            }
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for LayerState {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(LayerState: ignore WlCompositor);
delegate_noop!(LayerState: ignore WlShm);
delegate_noop!(LayerState: ignore WlRegion);
delegate_noop!(LayerState: ignore WlSurface);
delegate_noop!(LayerState: ignore WlShmPool);
delegate_noop!(LayerState: ignore WlBuffer);
delegate_noop!(LayerState: ignore ZwlrLayerShellV1);

impl Dispatch<ZwlrLayerSurfaceV1, ()> for LayerState {
    fn event(
        state: &mut Self,
        surface: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                surface.ack_configure(serial);
                let w = if width == 0 { 1280 } else { width };
                let h = if height == 0 { 720 } else { height };
                state.configured_size = Some((w, h));
                if !state.commit_frame(w, h, qh) {
                    if let Some(cb) = state.pending_ack.take() {
                        cb(false, None);
                    }
                } else {
                    let _ = conn.flush();
                }
            }
            zwlr_layer_surface_v1::Event::Closed => {
                state.teardown_surface(false);
            }
            _ => {}
        }
    }
}

struct ProbeState;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for ProbeState {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(ProbeState: ignore WlCompositor);
delegate_noop!(ProbeState: ignore WlShm);
delegate_noop!(ProbeState: ignore ZwlrLayerShellV1);

fn create_shm_file(pixels: &[u8]) -> std::io::Result<File> {
    // SAFETY: `memfd_create` receives a valid static NUL-terminated C string and `MFD_CLOEXEC`,
    // returning either a fresh uniquely owned anonymous fd or `-1`.
    let raw_fd =
        unsafe { libc::memfd_create(c"alan-companion-overlay".as_ptr(), libc::MFD_CLOEXEC) };
    if raw_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `raw_fd >= 0` is uniquely owned by this function.
    let owned = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    let mut file = File::from(owned);
    file.write_all(pixels)?;
    file.flush()?;
    Ok(file)
}

/// Probe whether the live Wayland compositor advertises `wl_compositor`, `wl_shm`, and
/// `zwlr_layer_shell_v1`.
pub(super) fn probe_layer_shell_available() -> bool {
    let Ok(conn) = Connection::connect_to_env() else {
        return false;
    };
    let Ok((globals, queue)) = registry_queue_init::<ProbeState>(&conn) else {
        return false;
    };
    let qh = queue.handle();
    globals.bind::<WlCompositor, _, _>(&qh, 1..=6, ()).is_ok()
        && globals.bind::<WlShm, _, _>(&qh, 1..=2, ()).is_ok()
        && globals
            .bind::<ZwlrLayerShellV1, _, _>(&qh, 1..=4, ())
            .is_ok()
}

/// Pure-Rust `zwlr-layer-shell-v1` overlay thread wrapper implementing [`LinuxCompanionOverlay`].
pub(super) struct LayerShellOverlay {
    tx: Option<mpsc::Sender<OverlayCmd>>,
    wake: WakeSender,
    thread: Option<JoinHandle<()>>,
}

impl LayerShellOverlay {
    /// Connect to the live Wayland compositor and spawn the click-through overlay thread.
    pub(super) fn try_new() -> Option<Self> {
        let conn = Connection::connect_to_env().ok()?;
        let (globals, event_queue) = registry_queue_init::<LayerState>(&conn).ok()?;
        let qh = event_queue.handle();
        let compositor = globals.bind::<WlCompositor, _, _>(&qh, 1..=6, ()).ok()?;
        let shm = globals.bind::<WlShm, _, _>(&qh, 1..=2, ()).ok()?;
        let layer_shell = globals
            .bind::<ZwlrLayerShellV1, _, _>(&qh, 1..=4, ())
            .ok()?;
        let (wake, wake_read_fd) = WakeSender::new_pair().ok()?;
        let (tx, rx) = mpsc::channel::<OverlayCmd>();
        let thread = std::thread::Builder::new()
            .name("alan-layer-shell-overlay".into())
            .spawn(move || {
                run_overlay_loop(
                    conn,
                    event_queue,
                    compositor,
                    shm,
                    layer_shell,
                    rx,
                    wake_read_fd,
                );
            })
            .ok()?;
        Some(Self {
            tx: Some(tx),
            wake,
            thread: Some(thread),
        })
    }
}

impl LinuxCompanionOverlay for LayerShellOverlay {
    fn sync_with_ack(&mut self, spec: &OverlayRenderSpec, on_ack: Option<OverlayAckCallback>) {
        if let Some(tx) = &self.tx {
            let sent = tx.send(OverlayCmd::Sync {
                spec: spec.clone(),
                on_ack,
            });
            if let Err(mpsc::SendError(OverlayCmd::Sync {
                on_ack: Some(cb), ..
            })) = sent
            {
                cb(false, None);
            } else {
                self.wake.wake();
            }
        } else if let Some(cb) = on_ack {
            cb(false, None);
        }
    }

    fn hide_and_close(&mut self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(OverlayCmd::HideAndClose);
            self.wake.wake();
        }
    }
}

impl Drop for LayerShellOverlay {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(OverlayCmd::Shutdown);
            self.wake.wake();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn drain_wake_fd(fd: &OwnedFd) {
    let mut buf = [0u8; 32];
    loop {
        // SAFETY: `fd` is a valid non-blocking pipe read descriptor and `buf` is writable.
        let n = unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
    }
}

fn run_overlay_loop(
    conn: Connection,
    mut event_queue: wayland_client::EventQueue<LayerState>,
    compositor: WlCompositor,
    shm: WlShm,
    layer_shell: ZwlrLayerShellV1,
    rx: mpsc::Receiver<OverlayCmd>,
    wake_read_fd: OwnedFd,
) {
    let qh = event_queue.handle();
    let mut state = LayerState {
        compositor,
        shm,
        layer_shell,
        wl_surface: None,
        layer_surface: None,
        active_frame: None,
        configured_size: None,
        current_spec: OverlayRenderSpec::default(),
        frame_seq: 0,
        pending_frame_cb: None,
        pending_ack: None,
    };

    loop {
        let mut shutdown = false;
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                OverlayCmd::Sync { spec, on_ack } => {
                    if let Some(prev) = state.pending_ack.take() {
                        prev(false, None);
                    }
                    state.pending_frame_cb = None;
                    state.current_spec = spec;
                    if !state.current_spec.visible
                        || !state.current_spec.click_through
                        || state.current_spec.suspended_for_secure_input
                    {
                        state.teardown_surface(false);
                        if let Some(cb) = on_ack {
                            cb(false, None);
                        }
                    } else {
                        state.pending_ack = on_ack;
                        state.ensure_surface(&qh);
                        if let Some((w, h)) = state.configured_size
                            && !state.commit_frame(w, h, &qh)
                            && let Some(cb) = state.pending_ack.take()
                        {
                            cb(false, None);
                        }
                    }
                }
                OverlayCmd::HideAndClose => {
                    state.current_spec = OverlayRenderSpec::default();
                    state.teardown_surface(false);
                }
                OverlayCmd::Shutdown => {
                    state.teardown_surface(false);
                    shutdown = true;
                    break;
                }
            }
        }
        let _ = conn.flush();
        if shutdown {
            break;
        }
        if event_queue.dispatch_pending(&mut state).is_err() {
            break;
        }
        let Some(guard) = event_queue.prepare_read() else {
            continue;
        };
        let mut pollfds = [
            libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_read_fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: `pollfds` points to 2 initialized `libc::pollfd` entries with valid fds.
        let ready = unsafe { libc::poll(pollfds.as_mut_ptr(), 2, -1) };
        if ready < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if (pollfds[1].revents & libc::POLLIN) != 0 {
            drain_wake_fd(&wake_read_fd);
        }
        if (pollfds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
            if guard.read().is_err() {
                break;
            }
            if event_queue.dispatch_pending(&mut state).is_err() {
                break;
            }
        } else {
            drop(guard);
        }
    }
    state.teardown_surface(false);
    let _ = conn.flush();
}
