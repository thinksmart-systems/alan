//! Pure-Rust Linux Wayland `ext-session-lock-v1` screen locker (`--mode lock`, `ADR-0076`).
//!
//! Zero C `gtk4-session-lock` bindings: speaks `ext-session-lock-v1` directly over
//! `wayland-client`, locks every connected (and hotplugged) `wl_output` with a `#0c0e11`
//! `memfd_create` ARGB8888 surface matching Plymouth and `Board`, reads `wl_keyboard` input
//! into [`GreeterViewState`], verifies credentials off-thread via [`LockVerifier`], and calls
//! `ext_session_lock_v1.unlock_and_destroy()` strictly upon verified authentication success.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, mpsc};

use anyhow::{Context, Result, bail};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::{self, KeyState, WlKeyboard};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_manager_v1::ExtSessionLockManagerV1;
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_surface_v1::{
    self, ExtSessionLockSurfaceV1,
};
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_v1::{
    self, ExtSessionLockV1,
};

use super::auth::{LockVerifier, LockVerifyOutcome, UnixChkpwdVerifier, current_session_username};
use super::lock_render::{
    LockKeyAction, LockKeyModifiers, LockVisualState, evdev_keycode_to_action, render_lock_frame,
};
use super::state::GreeterViewState;
use super::{GreeterConfig, GreeterMode};

const KEY_LEFTSHIFT: u32 = 42;
const KEY_RIGHTSHIFT: u32 = 54;
const KEY_LEFTCTRL: u32 = 29;
const KEY_RIGHTCTRL: u32 = 97;
const KEY_CAPSLOCK: u32 = 58;

/// Non-blocking pipe pair used to wake the Wayland `poll(2)` loop when background auth completes.
struct WakePipe {
    read_fd: OwnedFd,
    write_fd: OwnedFd,
}

impl WakePipe {
    fn new() -> std::io::Result<Self> {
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
        Ok(Self { read_fd, write_fd })
    }

    fn drain(&self) {
        let mut buf = [0u8; 32];
        loop {
            // SAFETY: `read_fd` is a valid non-blocking pipe read end and `buf` is writable.
            let n = unsafe { libc::read(self.read_fd.as_raw_fd(), buf.as_mut_ptr().cast(), 32) };
            if n <= 0 {
                break;
            }
        }
    }
}

struct ActiveShmBuffer {
    pool: WlShmPool,
    buffer: WlBuffer,
    _file: File,
}

impl Drop for ActiveShmBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
    }
}

struct LockedOutput {
    output: WlOutput,
    wl_surface: Option<WlSurface>,
    lock_surface: Option<ExtSessionLockSurfaceV1>,
    configured_size: Option<(u32, u32)>,
    active_buffer: Option<ActiveShmBuffer>,
}

impl LockedOutput {
    fn new(output: WlOutput) -> Self {
        Self {
            output,
            wl_surface: None,
            lock_surface: None,
            configured_size: None,
            active_buffer: None,
        }
    }

    fn teardown_surface(&mut self) {
        self.active_buffer = None;
        if let Some(ls) = self.lock_surface.take() {
            ls.destroy();
        }
        if let Some(surf) = self.wl_surface.take() {
            surf.destroy();
        }
        self.configured_size = None;
    }
}

impl Drop for LockedOutput {
    fn drop(&mut self) {
        self.teardown_surface();
        if self.output.version() >= 3 {
            self.output.release();
        }
    }
}

struct LockClientState {
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    seat: Option<WlSeat>,
    keyboard: Option<WlKeyboard>,
    lock_manager: Option<ExtSessionLockManagerV1>,
    session_lock: Option<ExtSessionLockV1>,
    outputs: HashMap<u32, LockedOutput>,
    view: GreeterViewState,
    modifiers: LockKeyModifiers,
    saw_xkb_modifiers: bool,
    left_shift: bool,
    right_shift: bool,
    left_ctrl: bool,
    right_ctrl: bool,
    locked_acked: bool,
    pending_unlock: bool,
    finished: bool,
    unlocked: bool,
    verifier: Arc<dyn LockVerifier>,
    auth_tx: mpsc::Sender<LockVerifyOutcome>,
    wake_write_fd: OwnedFd,
}

impl LockClientState {
    fn new(
        config: &GreeterConfig,
        username: String,
        verifier: Arc<dyn LockVerifier>,
        auth_tx: mpsc::Sender<LockVerifyOutcome>,
        wake_write_fd: OwnedFd,
    ) -> Self {
        Self {
            compositor: None,
            shm: None,
            seat: None,
            keyboard: None,
            lock_manager: None,
            session_lock: None,
            outputs: HashMap::new(),
            view: GreeterViewState::new(GreeterMode::Lock, config.default_compositor, username),
            modifiers: LockKeyModifiers::default(),
            saw_xkb_modifiers: false,
            left_shift: false,
            right_shift: false,
            left_ctrl: false,
            right_ctrl: false,
            locked_acked: false,
            pending_unlock: false,
            finished: false,
            unlocked: false,
            verifier,
            auth_tx,
            wake_write_fd,
        }
    }

    fn visual_state(&self) -> LockVisualState {
        LockVisualState {
            dot_count: self.view.masked_dots(),
            busy: self.view.busy,
            has_error: self.view.error.is_some(),
        }
    }

    fn attach_lock_surface_for_output(&mut self, output_name: u32, qh: &QueueHandle<Self>) {
        let (Some(compositor), Some(lock)) = (self.compositor.as_ref(), self.session_lock.as_ref())
        else {
            return;
        };
        let Some(entry) = self.outputs.get_mut(&output_name) else {
            return;
        };
        if entry.lock_surface.is_some() {
            return;
        }
        let wl_surface = compositor.create_surface(qh, ());
        // Per ext-session-lock-v1, DO NOT commit `wl_surface` before the first `configure` +
        // `ack_configure` (committing early or with a null buffer is a protocol error).
        let lock_surface = lock.get_lock_surface(&wl_surface, &entry.output, qh, output_name);
        entry.wl_surface = Some(wl_surface);
        entry.lock_surface = Some(lock_surface);
    }

    fn attach_all_outputs(&mut self, qh: &QueueHandle<Self>) {
        let names: Vec<u32> = self.outputs.keys().copied().collect();
        for name in names {
            self.attach_lock_surface_for_output(name, qh);
        }
    }

    fn redraw_output(&mut self, output_name: u32, qh: &QueueHandle<Self>) {
        let visual = self.visual_state();
        let Some(shm) = self.shm.as_ref() else {
            return;
        };
        let Some(entry) = self.outputs.get_mut(&output_name) else {
            return;
        };
        let (Some((w, h)), Some(wl_surface)) = (entry.configured_size, entry.wl_surface.as_ref())
        else {
            return;
        };
        let Some(rendered) = render_lock_frame(w, h, visual) else {
            return;
        };
        let Ok(file) = create_shm_file(&rendered.pixels) else {
            return;
        };
        let (Ok(byte_len), Ok(w_i32), Ok(h_i32), Ok(stride_i32)) = (
            i32::try_from(rendered.pixels.len()),
            i32::try_from(rendered.width),
            i32::try_from(rendered.height),
            i32::try_from(rendered.stride),
        ) else {
            return;
        };
        let pool = shm.create_pool(file.as_fd(), byte_len, qh, ());
        let buffer = pool.create_buffer(0, w_i32, h_i32, stride_i32, Format::Argb8888, qh, ());
        wl_surface.attach(Some(&buffer), 0, 0);
        wl_surface.damage(0, 0, w_i32, h_i32);
        wl_surface.commit();
        entry.active_buffer = Some(ActiveShmBuffer {
            pool,
            buffer,
            _file: file,
        });
    }

    fn redraw_all_outputs(&mut self, qh: &QueueHandle<Self>) {
        let names: Vec<u32> = self.outputs.keys().copied().collect();
        for name in names {
            self.redraw_output(name, qh);
        }
    }

    fn handle_key_press(&mut self, keycode: u32, qh: &QueueHandle<Self>) {
        match keycode {
            KEY_LEFTSHIFT => {
                self.left_shift = true;
                if !self.saw_xkb_modifiers {
                    self.modifiers.shift = true;
                }
                return;
            }
            KEY_RIGHTSHIFT => {
                self.right_shift = true;
                if !self.saw_xkb_modifiers {
                    self.modifiers.shift = true;
                }
                return;
            }
            KEY_LEFTCTRL => {
                self.left_ctrl = true;
                if !self.saw_xkb_modifiers {
                    self.modifiers.ctrl = true;
                }
                return;
            }
            KEY_RIGHTCTRL => {
                self.right_ctrl = true;
                if !self.saw_xkb_modifiers {
                    self.modifiers.ctrl = true;
                }
                return;
            }
            KEY_CAPSLOCK => {
                if !self.saw_xkb_modifiers {
                    self.modifiers.caps_lock = !self.modifiers.caps_lock;
                }
                return;
            }
            _ => {}
        }

        let mut dirty = false;
        match evdev_keycode_to_action(keycode, self.modifiers) {
            LockKeyAction::Char(ch) => {
                dirty = self.view.push_secret_char(ch);
            }
            LockKeyAction::Backspace => {
                dirty = self.view.pop_secret_char();
            }
            LockKeyAction::Clear => {
                if !self.view.secret_is_empty() || self.view.error.is_some() {
                    self.view.clear_secret();
                    self.view.error = None;
                    dirty = true;
                }
            }
            LockKeyAction::Submit => {
                match self.view.begin_submit() {
                    Ok(payload) => {
                        dirty = true;
                        let verifier = Arc::clone(&self.verifier);
                        let tx = self.auth_tx.clone();
                        let wake_fd = self.wake_write_fd.try_clone().ok();
                        if let Err(err) = std::thread::Builder::new()
                            .name("alan-lock-verify".to_string())
                            .spawn(move || {
                                let outcome = verifier.verify(&payload.username, &payload.secret);
                                drop(payload);
                                let _ = tx.send(outcome);
                                if let Some(fd) = wake_fd {
                                    let byte = 1u8;
                                    // SAFETY: `fd` is a valid non-blocking pipe write end.
                                    let _ = unsafe {
                                        libc::write(fd.as_raw_fd(), (&raw const byte).cast(), 1)
                                    };
                                }
                            })
                        {
                            self.view.apply_failure(format!(
                                "Unable to start authentication worker: {err}"
                            ));
                        }
                    }
                    Err(_) => {
                        dirty = true;
                    }
                }
            }
            LockKeyAction::Ignore => {}
        }

        if dirty {
            self.redraw_all_outputs(qh);
        }
    }

    fn handle_key_release(&mut self, keycode: u32) {
        match keycode {
            KEY_LEFTSHIFT => {
                self.left_shift = false;
                if !self.saw_xkb_modifiers {
                    self.modifiers.shift = self.right_shift;
                }
            }
            KEY_RIGHTSHIFT => {
                self.right_shift = false;
                if !self.saw_xkb_modifiers {
                    self.modifiers.shift = self.left_shift;
                }
            }
            KEY_LEFTCTRL => {
                self.left_ctrl = false;
                if !self.saw_xkb_modifiers {
                    self.modifiers.ctrl = self.right_ctrl;
                }
            }
            KEY_RIGHTCTRL => {
                self.right_ctrl = false;
                if !self.saw_xkb_modifiers {
                    self.modifiers.ctrl = self.left_ctrl;
                }
            }
            _ => {}
        }
    }

    fn finish_unlock(&mut self) {
        self.unlocked = true;
        self.pending_unlock = false;
        // Per ext-session-lock-v1, send `unlock_and_destroy` BEFORE tearing down lock surfaces
        // so the compositor does not flash a solid-color fallback frame.
        if let Some(lock) = self.session_lock.take() {
            lock.unlock_and_destroy();
        }
        for entry in self.outputs.values_mut() {
            entry.teardown_surface();
        }
    }

    fn apply_verify_outcome(&mut self, outcome: LockVerifyOutcome, qh: &QueueHandle<Self>) {
        match outcome {
            LockVerifyOutcome::Unlocked => {
                self.view.apply_success();
                if self.locked_acked {
                    self.finish_unlock();
                } else {
                    // Per ext-session-lock-v1, `unlock_and_destroy` is only valid after `locked`.
                    self.pending_unlock = true;
                }
            }
            LockVerifyOutcome::Denied(msg) | LockVerifyOutcome::Unavailable(msg) => {
                self.view.apply_failure(msg);
                self.redraw_all_outputs(qh);
            }
        }
    }
}

impl Dispatch<WlRegistry, ()> for LockClientState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_compositor" if state.compositor.is_none() => {
                    state.compositor =
                        Some(registry.bind::<WlCompositor, _, _>(name, version.min(6), qh, ()));
                }
                "wl_shm" if state.shm.is_none() => {
                    state.shm = Some(registry.bind::<WlShm, _, _>(name, version.min(2), qh, ()));
                }
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind::<WlSeat, _, _>(name, version.min(7), qh, ()));
                }
                "wl_output" => {
                    let output = registry.bind::<WlOutput, _, _>(name, version.min(4), qh, name);
                    state.outputs.insert(name, LockedOutput::new(output));
                    if state.session_lock.is_some() {
                        state.attach_lock_surface_for_output(name, qh);
                    }
                }
                "ext_session_lock_manager_v1" if state.lock_manager.is_none() => {
                    state.lock_manager = Some(registry.bind::<ExtSessionLockManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                state.outputs.remove(&name);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for LockClientState {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            } else if !caps.contains(Capability::Keyboard)
                && let Some(kb) = state.keyboard.take()
                && kb.version() >= 3
            {
                kb.release();
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for LockClientState {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_locked,
                ..
            } => {
                // Standard XKB modifier bitmasks on Linux: Shift=0x1, Lock=0x2, Control=0x4.
                state.saw_xkb_modifiers = true;
                state.modifiers.shift = (mods_depressed & 0x1) != 0;
                state.modifiers.caps_lock = (mods_locked & 0x2) != 0;
                state.modifiers.ctrl = (mods_depressed & 0x4) != 0;
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(KeyState::Pressed),
                ..
            } => {
                state.handle_key_press(key, qh);
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(KeyState::Released),
                ..
            } => {
                state.handle_key_release(key);
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtSessionLockV1, ()> for LockClientState {
    fn event(
        state: &mut Self,
        lock: &ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_session_lock_v1::Event::Locked => {
                state.locked_acked = true;
                if state.pending_unlock {
                    state.finish_unlock();
                }
            }
            ext_session_lock_v1::Event::Finished => {
                state.finished = true;
                // Per ext-session-lock-v1, `finished` means the lock is no longer active; always
                // destroy (never `unlock_and_destroy`, which triggers `InvalidUnlock`).
                lock.destroy();
                state.session_lock = None;
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtSessionLockSurfaceV1, u32> for LockClientState {
    fn event(
        state: &mut Self,
        surface: &ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        output_name: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            surface.ack_configure(serial);
            if let Some(entry) = state.outputs.get_mut(output_name) {
                entry.configured_size = Some((width.max(1), height.max(1)));
            }
            state.redraw_output(*output_name, qh);
        }
    }
}

impl Dispatch<WlOutput, u32> for LockClientState {
    fn event(
        _: &mut Self,
        _: &WlOutput,
        _: wl_output::Event,
        _: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(LockClientState: ignore WlCompositor);
delegate_noop!(LockClientState: ignore WlShm);
delegate_noop!(LockClientState: ignore WlSurface);
delegate_noop!(LockClientState: ignore WlShmPool);
delegate_noop!(LockClientState: ignore WlBuffer);
delegate_noop!(LockClientState: ignore ExtSessionLockManagerV1);

fn create_shm_file(pixels: &[u8]) -> std::io::Result<File> {
    // SAFETY: c-string literal is valid NUL-terminated UTF-8 and `MFD_CLOEXEC` is a valid flag.
    let raw_fd = unsafe { libc::memfd_create(c"alan-greeter-lock".as_ptr(), libc::MFD_CLOEXEC) };
    if raw_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `raw_fd` was just created by `memfd_create` and is uniquely owned here.
    let mut file = unsafe { File::from_raw_fd(raw_fd) };
    file.write_all(pixels)?;
    file.flush()?;
    Ok(file)
}

/// Production `--mode lock` entrypoint connecting to `$WAYLAND_DISPLAY` and verifying via
/// `unix_chkpwd`.
pub fn run_lock_screen(config: GreeterConfig) -> Result<()> {
    let conn =
        Connection::connect_to_env().context("failed to connect to Wayland display for lock")?;
    let username = current_session_username();
    if username.is_empty() {
        bail!("unable to resolve current OS session username for lock screen");
    }
    let verifier = Arc::new(UnixChkpwdVerifier::system());
    run_lock_session_with_verifier(conn, config, username, verifier)
}

/// Testable `ext-session-lock-v1` session runner accepting an explicit Wayland [`Connection`]
/// and [`LockVerifier`].
pub fn run_lock_session_with_verifier(
    conn: Connection,
    config: GreeterConfig,
    username: String,
    verifier: Arc<dyn LockVerifier>,
) -> Result<()> {
    let wake = WakePipe::new().context("create wake pipe")?;
    let wake_write = wake.write_fd.try_clone().context("clone wake pipe fd")?;
    let (auth_tx, auth_rx) = mpsc::channel::<LockVerifyOutcome>();

    let mut event_queue: EventQueue<LockClientState> = conn.new_event_queue();
    let qh = event_queue.handle();
    let mut state = LockClientState::new(&config, username, verifier, auth_tx, wake_write);

    let _registry = conn.display().get_registry(&qh, ());
    event_queue
        .roundtrip(&mut state)
        .context("initial Wayland registry roundtrip failed")?;
    event_queue
        .roundtrip(&mut state)
        .context("Wayland seat/output roundtrip failed")?;

    let Some(lock_manager) = state.lock_manager.clone() else {
        bail!("Wayland compositor does not advertise ext_session_lock_manager_v1");
    };
    if state.compositor.is_none() || state.shm.is_none() {
        bail!("Wayland compositor missing wl_compositor or wl_shm");
    }

    let lock = lock_manager.lock(&qh, ());
    state.session_lock = Some(lock);
    state.attach_all_outputs(&qh);
    conn.flush().context("flush ext_session_lock_v1.lock")?;

    loop {
        while let Ok(outcome) = auth_rx.try_recv() {
            state.apply_verify_outcome(outcome, &qh);
        }
        let _ = conn.flush();
        if state.unlocked {
            let _ = event_queue.roundtrip(&mut state);
            return Ok(());
        }
        if state.finished {
            bail!("compositor finished ext_session_lock_v1 without unlock");
        }
        event_queue
            .dispatch_pending(&mut state)
            .context("dispatch Wayland lock events")?;
        if state.unlocked {
            let _ = event_queue.roundtrip(&mut state);
            return Ok(());
        }
        if state.finished {
            bail!("compositor finished ext_session_lock_v1 without unlock");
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
                fd: wake.read_fd.as_raw_fd(),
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
            return Err(err).context("poll Wayland lock fd");
        }
        if (pollfds[1].revents & libc::POLLIN) != 0 {
            wake.drain();
        }
        if (pollfds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    continue;
                }
                Err(err) => return Err(err).context("read Wayland lock events"),
            }
            event_queue
                .dispatch_pending(&mut state)
                .context("dispatch Wayland lock events after read")?;
        } else {
            drop(guard);
        }
    }
}
