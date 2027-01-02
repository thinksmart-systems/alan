//! In-process Linux Smithay unit tests for Wayland `ext-session-lock-v1` isolation and
//! fullscreen `--greeter` mode (`ADR-0076`, Task `3.3`).

#![cfg(target_os = "linux")]

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alan_sysfs::surface_bridge::RoutedInputEvent;
use alan_sysfs::{LockState, SysCompositorBackend, WindowRect};
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::wayland_server::Display;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_output, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1, ext_session_lock_surface_v1, ext_session_lock_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use crate::OutputConfig;
use crate::config::{AlanCompConfig, InputConfig};
use crate::smithay::state::{ClientState, SmithayCompState};
use crate::state::AlanCompBackend;

fn must<T, E: std::fmt::Debug>(res: Result<T, E>, ctx: &str) -> T {
    res.unwrap_or_else(|err| panic!("{ctx}: {err:?}"))
}

fn pump_wayland(display: &mut Display<SmithayCompState>, state: &mut SmithayCompState) {
    let _ = display.dispatch_clients(state);
    state.sync_layout_to_wayland();
    let _ = display.flush_clients();
}

fn create_solid_shm_buffer<D>(
    shm: &wl_shm::WlShm,
    qh: &QueueHandle<D>,
    width: u32,
    height: u32,
) -> (
    tempfile::NamedTempFile,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
)
where
    D: Dispatch<wl_shm_pool::WlShmPool, ()> + Dispatch<wl_buffer::WlBuffer, ()> + 'static,
{
    let stride = width * 4;
    let size = (stride * height) as usize;
    let mut file = must(tempfile::NamedTempFile::new(), "create shm tempfile");
    let pixels = vec![0xFFu8; size];
    must(file.write_all(&pixels), "write shm pixels");
    must(file.flush(), "flush shm file");
    let pool = shm.create_pool(file.as_file().as_fd(), size as i32, qh, ());
    let buffer = pool.create_buffer(
        0,
        width as i32,
        height as i32,
        stride as i32,
        wl_shm::Format::Argb8888,
        qh,
        (),
    );
    (file, pool, buffer)
}

#[derive(Default)]
struct DesktopClient {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    lock_manager: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    configured_size: Option<(i32, i32)>,
    configured: bool,
    lock_finished: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for DesktopClient {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind(name, 1, qh, ()));
                }
                "xdg_wm_base" => {
                    state.wm_base = Some(registry.bind(name, version.min(2), qh, ()));
                }
                "ext_session_lock_manager_v1" => {
                    state.lock_manager = Some(registry.bind(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

delegate_noop!(DesktopClient: ignore wl_compositor::WlCompositor);
delegate_noop!(DesktopClient: ignore wl_shm::WlShm);
delegate_noop!(DesktopClient: ignore wl_shm_pool::WlShmPool);
delegate_noop!(DesktopClient: ignore wl_buffer::WlBuffer);
delegate_noop!(DesktopClient: ignore wl_surface::WlSurface);
delegate_noop!(DesktopClient: ignore ext_session_lock_manager_v1::ExtSessionLockManagerV1);

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for DesktopClient {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for DesktopClient {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            state.configured = true;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for DesktopClient {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            state.configured_size = Some((width, height));
        }
    }
}

impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for DesktopClient {
    fn event(
        state: &mut Self,
        _: &ext_session_lock_v1::ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, ext_session_lock_v1::Event::Finished) {
            state.lock_finished = true;
        }
    }
}

#[derive(Default)]
struct LockClientState {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    output: Option<wl_output::WlOutput>,
    lock_manager: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    locked: bool,
    finished: bool,
    surface_configure: Option<(u32, u32, u32)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for LockClientState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_output" => {
                    state.output = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "ext_session_lock_manager_v1" => {
                    state.lock_manager = Some(registry.bind(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

delegate_noop!(LockClientState: ignore wl_compositor::WlCompositor);
delegate_noop!(LockClientState: ignore wl_shm::WlShm);
delegate_noop!(LockClientState: ignore wl_shm_pool::WlShmPool);
delegate_noop!(LockClientState: ignore wl_buffer::WlBuffer);
delegate_noop!(LockClientState: ignore wl_surface::WlSurface);
delegate_noop!(LockClientState: ignore wl_output::WlOutput);
delegate_noop!(LockClientState: ignore ext_session_lock_manager_v1::ExtSessionLockManagerV1);

impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for LockClientState {
    fn event(
        state: &mut Self,
        _: &ext_session_lock_v1::ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_session_lock_v1::Event::Locked => state.locked = true,
            ext_session_lock_v1::Event::Finished => state.finished = true,
            _ => {}
        }
    }
}

impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, ()> for LockClientState {
    fn event(
        state: &mut Self,
        _: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            state.surface_configure = Some((serial, width, height));
        }
    }
}

fn spawn_lock_client(
    display: &mut Display<SmithayCompState>,
    attach_surface: Arc<AtomicBool>,
    unlock_now: Arc<AtomicBool>,
    crash_now: Arc<AtomicBool>,
    attempt_invalid_unlock: bool,
    status_log: Arc<Mutex<Vec<String>>>,
) -> std::thread::JoinHandle<()> {
    let (server_sock, client_sock) = must(StdUnixStream::pair(), "create lock client socketpair");
    must(
        display
            .handle()
            .insert_client(server_sock, Arc::new(ClientState::default())),
        "insert lock client",
    );

    std::thread::spawn(move || {
        let conn = must(Connection::from_socket(client_sock), "from_socket");
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut app = LockClientState::default();
        let _registry = conn.display().get_registry(&qh, ());
        must(queue.roundtrip(&mut app), "lock registry roundtrip");

        let manager = app
            .lock_manager
            .clone()
            .unwrap_or_else(|| panic!("missing ext_session_lock_manager_v1"));
        let lock = manager.lock(&qh, ());
        must(queue.roundtrip(&mut app), "lock() roundtrip");

        if let Ok(mut log) = status_log.lock() {
            if app.locked {
                log.push("locked".to_string());
            }
            if app.finished {
                log.push("finished".to_string());
            }
        }

        if app.finished {
            if attempt_invalid_unlock {
                lock.unlock_and_destroy();
                let _ = queue.roundtrip(&mut app);
            } else {
                lock.destroy();
                let _ = queue.roundtrip(&mut app);
            }
            return;
        }

        let mut held_resources: Option<(
            wl_surface::WlSurface,
            ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
            tempfile::NamedTempFile,
            wl_shm_pool::WlShmPool,
            wl_buffer::WlBuffer,
        )> = None;

        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if crash_now.load(Ordering::Acquire) {
                // Drop Wayland connection immediately without calling `unlock_and_destroy`.
                return;
            }
            if attach_surface.load(Ordering::Acquire) && held_resources.is_none() {
                let comp = app
                    .compositor
                    .clone()
                    .unwrap_or_else(|| panic!("missing wl_compositor"));
                let shm = app.shm.clone().unwrap_or_else(|| panic!("missing wl_shm"));
                let output = app
                    .output
                    .clone()
                    .unwrap_or_else(|| panic!("missing wl_output"));
                let surf = comp.create_surface(&qh, ());
                let lock_surf = lock.get_lock_surface(&surf, &output, &qh, ());
                must(queue.roundtrip(&mut app), "get_lock_surface roundtrip");
                let (serial, width, height) = app
                    .surface_configure
                    .unwrap_or_else(|| panic!("missing ext_session_lock_surface_v1 configure"));
                if let Ok(mut log) = status_log.lock() {
                    log.push(format!("configure:{width}x{height}"));
                }
                lock_surf.ack_configure(serial);
                let (file, pool, buf) = create_solid_shm_buffer(&shm, &qh, width, height);
                surf.attach(Some(&buf), 0, 0);
                surf.commit();
                must(queue.roundtrip(&mut app), "lock surface commit roundtrip");
                held_resources = Some((surf, lock_surf, file, pool, buf));
            }
            if unlock_now.load(Ordering::Acquire) {
                lock.unlock_and_destroy();
                let _ = queue.roundtrip(&mut app);
                if let Some((surf, lock_surf, _file, pool, buf)) = held_resources.take() {
                    lock_surf.destroy();
                    surf.destroy();
                    buf.destroy();
                    pool.destroy();
                    let _ = queue.roundtrip(&mut app);
                }
                return;
            }
            let _ = queue.roundtrip(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }
    })
}

fn wait_for_log_entry(
    display: &mut Display<SmithayCompState>,
    state: &mut SmithayCompState,
    log: &Arc<Mutex<Vec<String>>>,
    entry: &str,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        pump_wayland(display, state);
        if let Ok(guard) = log.lock()
            && guard.iter().any(|item| item == entry)
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let snapshot = log.lock().map(|g| g.clone()).unwrap_or_default();
    panic!("timed out waiting for '{entry}', observed {snapshot:?}");
}

#[test]
fn session_lock_isolates_render_focus_rejects_concurrent_survives_crash_and_restores() {
    let rt = must(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build(),
        "build tokio runtime",
    );
    let (backend, _cmd_rx) = AlanCompBackend::with_command_channel(AlanCompConfig::default(), 32);
    let backend = Arc::new(backend);
    let event_loop: EventLoop<'static, SmithayCompState> =
        must(EventLoop::try_new(), "create calloop event loop");
    let mut display: Display<SmithayCompState> = must(Display::new(), "create Wayland display");
    let mut state = SmithayCompState::new(
        display.handle(),
        event_loop.handle(),
        Arc::clone(&backend),
        rt.handle().clone(),
        "wayland-session-lock-unit".to_string(),
        "seat0",
        &InputConfig::default(),
    );
    state.register_output(OutputConfig {
        name: "HEADLESS-1".to_string(),
        width: 128,
        height: 128,
        refresh_mhz: 60_000,
        logical_x: 0,
        logical_y: 0,
        scale: 1.0,
        enabled: true,
        dpms_on: Some(true),
        brightness_percent: Some(100),
    });

    // Map one desktop client (`org.alan.foot`).
    let (desktop_srv, desktop_cli) = must(StdUnixStream::pair(), "desktop socketpair");
    must(
        display
            .handle()
            .insert_client(desktop_srv, Arc::new(ClientState::default())),
        "insert desktop client",
    );
    let stop_desktop = Arc::new(AtomicBool::new(false));
    let stop_desktop_cl = Arc::clone(&stop_desktop);
    let desktop_thread = std::thread::spawn(move || {
        let conn = must(Connection::from_socket(desktop_cli), "desktop from_socket");
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut app = DesktopClient::default();
        let _registry = conn.display().get_registry(&qh, ());
        must(queue.roundtrip(&mut app), "desktop registry");

        let comp = app
            .compositor
            .clone()
            .unwrap_or_else(|| panic!("missing wl_compositor"));
        let shm = app.shm.clone().unwrap_or_else(|| panic!("missing wl_shm"));
        let wm = app
            .wm_base
            .clone()
            .unwrap_or_else(|| panic!("missing xdg_wm_base"));
        let surf = comp.create_surface(&qh, ());
        let xdg = wm.get_xdg_surface(&surf, &qh, ());
        let tl = xdg.get_toplevel(&qh, ());
        tl.set_app_id("org.alan.foot".to_string());
        surf.commit();
        let cfg_deadline = Instant::now() + Duration::from_secs(5);
        while !app.configured && Instant::now() < cfg_deadline {
            let _ = queue.roundtrip(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }
        let (_file, pool, buf) = create_solid_shm_buffer(&shm, &qh, 64, 64);
        surf.attach(Some(&buf), 0, 0);
        surf.commit();
        let _ = queue.roundtrip(&mut app);
        let life_deadline = Instant::now() + Duration::from_secs(15);
        while !stop_desktop_cl.load(Ordering::Acquire) && Instant::now() < life_deadline {
            let _ = queue.roundtrip(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }
        tl.destroy();
        xdg.destroy();
        surf.destroy();
        buf.destroy();
        pool.destroy();
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    while state.mapped_toplevels.is_empty() && Instant::now() < deadline {
        pump_wayland(&mut display, &mut state);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(state.mapped_toplevels.len(), 1);
    let foot_id = state
        .mapped_toplevels
        .keys()
        .next()
        .cloned()
        .unwrap_or_else(|| panic!("missing foot id"));
    let foot_surface = state
        .mapped_toplevels
        .get(&foot_id)
        .map(|tl| tl.wl_surface().clone())
        .unwrap_or_else(|| panic!("missing foot surface"));
    assert_eq!(state.stacked_render_targets().len(), 1);
    assert_eq!(
        state.seat.get_keyboard().and_then(|k| k.current_focus()),
        Some(foot_surface.clone())
    );
    assert_eq!(
        rt.block_on(backend.security_status())
            .unwrap_or_else(|c| panic!("security_status: {c}"))
            .lock_state,
        LockState::Unlocked
    );

    // 1. Lock Client #1 locks the session -> desktop hidden (#0c0e11 blank) and focus cleared.
    let attach_1 = Arc::new(AtomicBool::new(false));
    let crash_1 = Arc::new(AtomicBool::new(false));
    let log_1 = Arc::new(Mutex::new(Vec::<String>::new()));
    let lock_1_thread = spawn_lock_client(
        &mut display,
        Arc::clone(&attach_1),
        Arc::new(AtomicBool::new(false)),
        Arc::clone(&crash_1),
        false,
        Arc::clone(&log_1),
    );
    wait_for_log_entry(&mut display, &mut state, &log_1, "locked");

    assert!(state.is_session_locked());
    assert_eq!(
        rt.block_on(backend.security_status())
            .unwrap_or_else(|c| panic!("security_status: {c}"))
            .lock_state,
        LockState::Locked
    );
    assert!(
        state.stacked_render_targets().is_empty(),
        "before lock surface commits, compositor must render only solid #0c0e11 blank screen"
    );
    assert_eq!(
        state.seat.get_keyboard().and_then(|k| k.current_focus()),
        None
    );

    // Desktop focus commands and Shell-routed input must NOT steal focus while locked.
    state.apply_focus_window(&foot_id);
    state.handle_routed_input(RoutedInputEvent::KeyboardFocus {
        window_id: Some(foot_id),
    });
    assert_eq!(
        state.seat.get_keyboard().and_then(|k| k.current_focus()),
        None
    );

    // 2. Lock Client #1 maps its LockSurface -> render targets & focus belong ONLY to lock surface.
    attach_1.store(true, Ordering::Release);
    wait_for_log_entry(&mut display, &mut state, &log_1, "configure:128x128");
    pump_wayland(&mut display, &mut state);

    let targets = state.stacked_render_targets();
    assert_eq!(targets.len(), 1, "expected only active LockSurface");
    let lock_surface_1 = targets[0].0.clone();
    assert_ne!(lock_surface_1, foot_surface);
    assert_eq!(
        targets[0].1,
        WindowRect {
            x: 0,
            y: 0,
            width: 128,
            height: 128,
        }
    );
    assert_eq!(
        state.seat.get_keyboard().and_then(|k| k.current_focus()),
        Some(lock_surface_1.clone())
    );

    // 3. Concurrent Lock Client #2 is rejected (`finished`) and even an illegal `unlock_and_destroy`
    //    (guarding against Smithay 0.7.1's `InvalidUnlock` bug) must NOT unlock the session!
    let log_2 = Arc::new(Mutex::new(Vec::<String>::new()));
    let lock_2_thread = spawn_lock_client(
        &mut display,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        true,
        Arc::clone(&log_2),
    );
    wait_for_log_entry(&mut display, &mut state, &log_2, "finished");
    while !lock_2_thread.is_finished() {
        pump_wayland(&mut display, &mut state);
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = lock_2_thread.join();
    pump_wayland(&mut display, &mut state);

    assert!(
        state.is_session_locked(),
        "rejected concurrent lock client must never unlock active session"
    );
    assert_eq!(
        state.seat.get_keyboard().and_then(|k| k.current_focus()),
        Some(lock_surface_1)
    );

    // 4. Lock Client #1 crashes without `unlock_and_destroy` -> FAIL-CLOSED!
    crash_1.store(true, Ordering::Release);
    while !lock_1_thread.is_finished() {
        pump_wayland(&mut display, &mut state);
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = lock_1_thread.join();
    pump_wayland(&mut display, &mut state);

    assert!(
        state.is_session_locked(),
        "dead lock client must leave session locked fail-closed"
    );
    assert_eq!(
        rt.block_on(backend.security_status())
            .unwrap_or_else(|c| panic!("security_status: {c}"))
            .lock_state,
        LockState::Locked
    );
    assert!(
        state.stacked_render_targets().is_empty(),
        "crashed lock client must fall back to solid #0c0e11 blank screen"
    );
    assert_eq!(
        state.seat.get_keyboard().and_then(|k| k.current_focus()),
        None
    );

    // 5. Recovery Lock Client #3 acquires the dead lock, maps its surface, then unlocks cleanly.
    let unlock_3 = Arc::new(AtomicBool::new(false));
    let log_3 = Arc::new(Mutex::new(Vec::<String>::new()));
    let lock_3_thread = spawn_lock_client(
        &mut display,
        Arc::new(AtomicBool::new(true)),
        Arc::clone(&unlock_3),
        Arc::new(AtomicBool::new(false)),
        false,
        Arc::clone(&log_3),
    );
    wait_for_log_entry(&mut display, &mut state, &log_3, "configure:128x128");
    pump_wayland(&mut display, &mut state);
    assert_eq!(state.stacked_render_targets().len(), 1);
    assert_ne!(state.stacked_render_targets()[0].0, foot_surface);

    unlock_3.store(true, Ordering::Release);
    while !lock_3_thread.is_finished() {
        pump_wayland(&mut display, &mut state);
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = lock_3_thread.join();
    pump_wayland(&mut display, &mut state);

    assert!(!state.is_session_locked());
    assert_eq!(
        rt.block_on(backend.security_status())
            .unwrap_or_else(|c| panic!("security_status: {c}"))
            .lock_state,
        LockState::Unlocked
    );
    let restored = state.stacked_render_targets();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].0, foot_surface);
    assert_eq!(
        state.seat.get_keyboard().and_then(|k| k.current_focus()),
        Some(foot_surface)
    );

    stop_desktop.store(true, Ordering::Release);
    while !desktop_thread.is_finished() {
        pump_wayland(&mut display, &mut state);
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = desktop_thread.join();
}

#[test]
fn greeter_mode_rejects_session_lock_and_configures_fullscreen_toplevel() {
    let rt = must(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build(),
        "build tokio runtime",
    );
    let (backend, _cmd_rx) = AlanCompBackend::with_command_channel(AlanCompConfig::default(), 16);
    let event_loop: EventLoop<'static, SmithayCompState> =
        must(EventLoop::try_new(), "create calloop event loop");
    let mut display: Display<SmithayCompState> = must(Display::new(), "create Wayland display");
    let mut state = SmithayCompState::new(
        display.handle(),
        event_loop.handle(),
        Arc::new(backend),
        rt.handle().clone(),
        "wayland-greeter-unit".to_string(),
        "seat0",
        &InputConfig::default(),
    );
    state.set_greeter_mode(true);
    state.register_output(OutputConfig {
        name: "HEADLESS-1".to_string(),
        width: 1280,
        height: 720,
        refresh_mhz: 60_000,
        logical_x: 0,
        logical_y: 0,
        scale: 1.0,
        enabled: true,
        dpms_on: Some(true),
        brightness_percent: Some(100),
    });

    let (srv, cli) = must(StdUnixStream::pair(), "greeter socketpair");
    must(
        display
            .handle()
            .insert_client(srv, Arc::new(ClientState::default())),
        "insert greeter client",
    );
    let observed = Arc::new(Mutex::new((false, Option::<(i32, i32)>::None)));
    let observed_cl = Arc::clone(&observed);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_cl = Arc::clone(&stop);

    let client_thread = std::thread::spawn(move || {
        let conn = must(Connection::from_socket(cli), "greeter from_socket");
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut app = DesktopClient::default();
        let _registry = conn.display().get_registry(&qh, ());
        must(queue.roundtrip(&mut app), "greeter registry");

        let lock_mgr = app
            .lock_manager
            .clone()
            .unwrap_or_else(|| panic!("missing ext_session_lock_manager_v1"));
        let lock = lock_mgr.lock(&qh, ());
        must(queue.roundtrip(&mut app), "greeter lock attempt");
        lock.destroy();

        let comp = app
            .compositor
            .clone()
            .unwrap_or_else(|| panic!("missing wl_compositor"));
        let shm = app.shm.clone().unwrap_or_else(|| panic!("missing wl_shm"));
        let wm = app
            .wm_base
            .clone()
            .unwrap_or_else(|| panic!("missing xdg_wm_base"));
        let surf = comp.create_surface(&qh, ());
        let xdg = wm.get_xdg_surface(&surf, &qh, ());
        let tl = xdg.get_toplevel(&qh, ());
        tl.set_app_id("systems.thinksmart.alan-greeter".to_string());
        surf.commit();
        let cfg_deadline = Instant::now() + Duration::from_secs(5);
        while !app.configured && Instant::now() < cfg_deadline {
            let _ = queue.roundtrip(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Ok(mut guard) = observed_cl.lock() {
            *guard = (app.lock_finished, app.configured_size);
        }
        let (_file, pool, buf) = create_solid_shm_buffer(&shm, &qh, 128, 128);
        surf.attach(Some(&buf), 0, 0);
        surf.commit();
        let _ = queue.roundtrip(&mut app);

        let life_deadline = Instant::now() + Duration::from_secs(10);
        while !stop_cl.load(Ordering::Acquire) && Instant::now() < life_deadline {
            let _ = queue.roundtrip(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }
        tl.destroy();
        xdg.destroy();
        surf.destroy();
        buf.destroy();
        pool.destroy();
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    while state.mapped_toplevels.is_empty() && Instant::now() < deadline {
        pump_wayland(&mut display, &mut state);
        std::thread::sleep(Duration::from_millis(5));
    }
    pump_wayland(&mut display, &mut state);

    assert!(!state.is_session_locked());
    let (lock_finished, configured_size) = observed.lock().map(|g| *g).unwrap_or((false, None));
    assert!(
        lock_finished,
        "greeter mode must reject ext-session-lock-v1 requests via finished"
    );
    assert_eq!(
        configured_size,
        Some((1280, 720)),
        "greeter toplevel must receive full logical output size on initial configure"
    );
    let targets = state.stacked_render_targets();
    assert_eq!(targets.len(), 1);
    assert_eq!(
        targets[0].1,
        WindowRect {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        }
    );

    stop.store(true, Ordering::Release);
    while !client_thread.is_finished() {
        pump_wayland(&mut display, &mut state);
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = client_thread.join();
}
