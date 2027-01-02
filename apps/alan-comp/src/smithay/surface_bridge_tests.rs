//! Focused Linux Smithay unit tests for Texture-in-Tile Shell input handoff (`ADR-0076`).

#![cfg(target_os = "linux")]

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alan_sysfs::WindowRect;
use alan_sysfs::surface_bridge::{
    CompositorToShellMessage, PopupSurfaceState, RoutedInputEvent, ShellToCompositorMessage,
    SurfaceTransform,
};
use smithay::backend::input::ButtonState;
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::wayland_server::Display;
use smithay::utils::{Logical, Rectangle, Size, Transform};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use crate::OutputConfig;
use crate::config::{AlanCompConfig, InputConfig};
use crate::smithay::state::{ClientState, SmithayCompState};
use crate::smithay::surface_bridge_shm::{map_smithay_transform, untransform_pixel};
use crate::state::AlanCompBackend;

fn must<T, E: std::fmt::Debug>(res: Result<T, E>, ctx: &str) -> T {
    res.unwrap_or_else(|err| panic!("{ctx}: {err:?}"))
}

#[derive(Default)]
struct ClientHarness {
    events: Arc<Mutex<Vec<String>>>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    shell_surface: Option<wl_surface::WlSurface>,
    foot_surface: Option<wl_surface::WlSurface>,
    pointer_target: Option<&'static str>,
    shell_configured: bool,
    foot_configured: bool,
}

impl ClientHarness {
    fn record(&self, entry: String) {
        if let Ok(mut log) = self.events.lock() {
            log.push(entry);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for ClientHarness {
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
                "wl_seat" => {
                    state.seat = Some(registry.bind(name, version.min(7), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for ClientHarness {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm::WlShm, ()> for ClientHarness {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for ClientHarness {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for ClientHarness {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for ClientHarness {
    fn event(
        _: &mut Self,
        _: &wl_surface::WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for ClientHarness {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
            && caps.contains(wl_seat::Capability::Pointer)
            && state.pointer.is_none()
        {
            state.pointer = Some(seat.get_pointer(qh, ()));
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for ClientHarness {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                let target = if state.foot_surface.as_ref() == Some(&surface) {
                    "foot"
                } else if state.shell_surface.as_ref() == Some(&surface) {
                    "shell"
                } else {
                    "other"
                };
                state.pointer_target = Some(target);
                state.record(format!("{target}:enter:{surface_x:.1},{surface_y:.1}"));
            }
            wl_pointer::Event::Leave { .. } => {
                state.pointer_target = None;
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                if let Some(target) = state.pointer_target {
                    state.record(format!("{target}:motion:{surface_x:.1},{surface_y:.1}"));
                }
            }
            wl_pointer::Event::Button {
                button,
                state: btn_state,
                ..
            } => {
                if let Some(target) = state.pointer_target {
                    let pressed = usize::from(matches!(
                        btn_state,
                        WEnum::Value(wl_pointer::ButtonState::Pressed)
                    ));
                    state.record(format!("{target}:button:{button},{pressed}"));
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for ClientHarness {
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

impl Dispatch<xdg_surface::XdgSurface, &'static str> for ClientHarness {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        tag: &&'static str,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            if *tag == "foot" {
                state.foot_configured = true;
            } else {
                state.shell_configured = true;
            }
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, &'static str> for ClientHarness {
    fn event(
        _: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        _: xdg_toplevel::Event,
        _: &&'static str,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

fn create_solid_shm_buffer(
    shm: &wl_shm::WlShm,
    qh: &QueueHandle<ClientHarness>,
    width: i32,
    height: i32,
) -> (std::fs::File, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer) {
    let stride = width * 4;
    let size = (stride * height) as usize;
    let mut file = must(tempfile::tempfile(), "create test shm file");
    must(file.write_all(&vec![0xFFu8; size]), "write test shm bytes");
    must(file.flush(), "flush test shm file");
    let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
    let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, qh, ());
    (file, pool, buffer)
}

fn pump_wayland(display: &mut Display<SmithayCompState>, state: &mut SmithayCompState) {
    let _ = display.dispatch_clients(state);
    let _ = display.flush_clients();
}

#[test]
fn routed_tile_click_releases_shell_click_grab_and_preserves_pointer_position() {
    let rt = must(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build(),
        "build tokio runtime",
    );
    let (backend, _cmd_rx) = AlanCompBackend::with_command_channel(AlanCompConfig::default(), 32);
    let event_loop: EventLoop<'static, SmithayCompState> =
        must(EventLoop::try_new(), "create calloop event loop");
    let mut display: Display<SmithayCompState> = must(Display::new(), "create Wayland display");
    let mut state = SmithayCompState::new(
        display.handle(),
        event_loop.handle(),
        Arc::new(backend),
        rt.handle().clone(),
        "wayland-click-grab-test".to_string(),
        "seat0",
        &InputConfig::default(),
    );
    state.register_output(OutputConfig {
        name: "HEADLESS-1".to_string(),
        width: 800,
        height: 600,
        refresh_mhz: 60_000,
        logical_x: 0,
        logical_y: 0,
        scale: 1.0,
        enabled: true,
        dpms_on: Some(true),
        brightness_percent: Some(100),
    });
    let (_bridge_rx, _bridge_wake) = state.surface_bridge.attach_bounded_test_outbound_queue(16);

    let (server_sock, client_sock) = must(StdUnixStream::pair(), "create socketpair");
    must(
        display
            .handle()
            .insert_client(server_sock, Arc::new(ClientState::default())),
        "insert Wayland client",
    );

    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let client_events = Arc::clone(&events);
    let client_stop = Arc::clone(&stop);

    let client_thread = std::thread::spawn(move || {
        let conn = must(Connection::from_socket(client_sock), "from_socket");
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut app = ClientHarness {
            events: client_events,
            ..Default::default()
        };
        let _registry = conn.display().get_registry(&qh, ());
        must(queue.roundtrip(&mut app), "registry roundtrip");
        must(queue.roundtrip(&mut app), "seat roundtrip");

        let compositor = app
            .compositor
            .clone()
            .unwrap_or_else(|| panic!("missing wl_compositor"));
        let shm = app.shm.clone().unwrap_or_else(|| panic!("missing wl_shm"));
        let wm_base = app
            .wm_base
            .clone()
            .unwrap_or_else(|| panic!("missing xdg_wm_base"));

        let (_shell_file, shell_pool, shell_buf) = create_solid_shm_buffer(&shm, &qh, 800, 600);
        let (_foot_file, foot_pool, foot_buf) = create_solid_shm_buffer(&shm, &qh, 400, 300);

        let shell_surface = compositor.create_surface(&qh, ());
        let shell_xdg = wm_base.get_xdg_surface(&shell_surface, &qh, "shell");
        let shell_tl = shell_xdg.get_toplevel(&qh, "shell");
        shell_tl.set_app_id("systems.thinksmart.alan".to_string());
        shell_surface.commit();
        app.shell_surface = Some(shell_surface.clone());

        let foot_surface = compositor.create_surface(&qh, ());
        let foot_xdg = wm_base.get_xdg_surface(&foot_surface, &qh, "foot");
        let foot_tl = foot_xdg.get_toplevel(&qh, "foot");
        foot_tl.set_app_id("org.alan.foot".to_string());
        foot_surface.commit();
        app.foot_surface = Some(foot_surface.clone());

        let cfg_deadline = Instant::now() + Duration::from_secs(5);
        while (!app.shell_configured || !app.foot_configured) && Instant::now() < cfg_deadline {
            let _ = queue.roundtrip(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.shell_configured && app.foot_configured);

        shell_surface.attach(Some(&shell_buf), 0, 0);
        shell_surface.commit();
        foot_surface.attach(Some(&foot_buf), 0, 0);
        foot_surface.commit();
        let _ = queue.roundtrip(&mut app);

        let life_deadline = Instant::now() + Duration::from_secs(10);
        while !client_stop.load(Ordering::Acquire) && Instant::now() < life_deadline {
            let _ = queue.roundtrip(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }

        foot_tl.destroy();
        foot_xdg.destroy();
        foot_surface.destroy();
        shell_tl.destroy();
        shell_xdg.destroy();
        shell_surface.destroy();
        foot_buf.destroy();
        foot_pool.destroy();
        shell_buf.destroy();
        shell_pool.destroy();
    });

    let map_deadline = Instant::now() + Duration::from_secs(5);
    while state.mapped_toplevels.len() < 2 && Instant::now() < map_deadline {
        pump_wayland(&mut display, &mut state);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(state.mapped_toplevels.len(), 2, "expected shell + foot");

    let foot_window_id = state
        .mapped_toplevels
        .keys()
        .find(|id| !state.is_shell_window(id))
        .cloned()
        .unwrap_or_else(|| panic!("missing external foot window"));
    let foot_surface = state
        .mapped_toplevels
        .get(&foot_window_id)
        .map(|tl| tl.wl_surface().clone())
        .unwrap_or_else(|| panic!("missing foot wl_surface"));

    state.handle_shell_bridge_message(ShellToCompositorMessage::SetTileGeometry {
        window_id: foot_window_id.clone(),
        width: 400,
        height: 300,
        screen_x: 100,
        screen_y: 80,
        visible: true,
        direct_scanout_eligible: false,
    });
    pump_wayland(&mut display, &mut state);

    // 1. Physical mouse press on the fullscreen Board Shell inside the tile at (150, 120)
    //    (= (50, 40) inside the tile). Smithay installs a ClickGrab pinned to the Shell surface.
    state.handle_pointer_motion_absolute((150.0, 120.0).into(), 10);
    state.handle_pointer_button(0x110, ButtonState::Pressed, 11);
    pump_wayland(&mut display, &mut state);

    let pointer = state
        .seat
        .get_pointer()
        .unwrap_or_else(|| panic!("missing pointer"));
    assert!(pointer.is_grabbed(), "expected physical Shell ClickGrab");
    let grab_surface = pointer
        .grab_start_data()
        .and_then(|start| start.focus.map(|(surf, _)| surf))
        .unwrap_or_else(|| panic!("missing Shell ClickGrab focus"));
    assert!(
        state.is_shell_surface(&grab_surface),
        "initial ClickGrab must belong to the Shell surface"
    );

    // 2. Shell replays PointerButton(Pressed) over the bridge without a preceding PointerMotion.
    //    alan-comp must unset the Shell's ClickGrab, transfer pointer focus to foot at (50, 40),
    //    deliver the click to foot, and establish foot's ClickGrab without echoing to Shell.
    state.handle_routed_input(RoutedInputEvent::PointerButton {
        window_id: foot_window_id,
        button: 0x110,
        pressed: true,
        time_ms: 12,
    });
    assert!(pointer.is_grabbed(), "expected external window ClickGrab");
    assert_eq!(
        pointer.current_focus(),
        Some(foot_surface.clone()),
        "pointer focus must move from Shell to external window"
    );
    let new_grab_surface = pointer
        .grab_start_data()
        .and_then(|start| start.focus.map(|(surf, _)| surf))
        .unwrap_or_else(|| panic!("missing external ClickGrab focus"));
    assert_eq!(
        new_grab_surface, foot_surface,
        "ClickGrab must now belong to the external window"
    );

    // 3. Subsequent physical drag + button release go directly to foot and end the ClickGrab.
    state.handle_pointer_motion_absolute((170.0, 140.0).into(), 13);
    state.handle_pointer_button(0x110, ButtonState::Released, 14);
    assert!(
        !pointer.is_grabbed(),
        "physical button release must end the external window ClickGrab"
    );

    let wait_deadline = Instant::now() + Duration::from_secs(5);
    let mut observed_all = false;
    while Instant::now() < wait_deadline {
        pump_wayland(&mut display, &mut state);
        if let Ok(log) = events.lock()
            && log.iter().any(|e| e == "foot:enter:50.0,40.0")
            && log.iter().any(|e| e == "foot:button:272,1")
            && log.iter().any(|e| e == "foot:motion:70.0,60.0")
            && log.iter().any(|e| e == "foot:button:272,0")
        {
            observed_all = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    stop.store(true, Ordering::Release);
    while !client_thread.is_finished() {
        pump_wayland(&mut display, &mut state);
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = client_thread.join();

    let final_log = events.lock().map(|g| g.clone()).unwrap_or_default();
    assert!(
        observed_all,
        "expected foot click-grab handoff events, got {final_log:?}"
    );
    let shell_presses = final_log
        .iter()
        .filter(|e| e.as_str() == "shell:button:272,1")
        .count();
    assert_eq!(
        shell_presses, 1,
        "routed click must not echo a duplicate button press back into the Shell: {final_log:?}"
    );
}

#[test]
fn untransform_pixel_inverts_all_eight_wayland_surface_transforms() {
    let raw_w: u32 = 4;
    let raw_h: u32 = 3;
    let area: Size<i32, Logical> = (raw_w as i32, raw_h as i32).into();
    for smithay_tf in [
        Transform::Normal,
        Transform::_90,
        Transform::_180,
        Transform::_270,
        Transform::Flipped,
        Transform::Flipped90,
        Transform::Flipped180,
        Transform::Flipped270,
    ] {
        let wire_tf = map_smithay_transform(smithay_tf);
        let expected_size = smithay_tf.transform_size(area);
        assert_eq!(
            wire_tf.transformed_size(raw_w, raw_h),
            (expected_size.w as u32, expected_size.h as u32),
            "size mismatch for {smithay_tf:?}"
        );
        assert_eq!(wire_tf == SurfaceTransform::Normal, wire_tf.is_normal());
        for sv in 0..raw_h {
            for su in 0..raw_w {
                let px: Rectangle<i32, Logical> =
                    Rectangle::new((su as i32, sv as i32).into(), (1, 1).into());
                let mapped = smithay_tf.transform_rect_in(px, &area);
                let tx = mapped.loc.x as u32;
                let ty = mapped.loc.y as u32;
                assert_eq!(
                    untransform_pixel(wire_tf, tx, ty, raw_w, raw_h),
                    (su, sv),
                    "inverse pixel mismatch for {smithay_tf:?} at raw ({su},{sv}) -> ({tx},{ty})"
                );
            }
        }
    }
}

#[test]
fn saturated_outbound_queue_retains_lifecycle_control_messages_in_fifo_order() {
    let rt = must(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build(),
        "build tokio runtime",
    );
    let (backend, _cmd_rx) = AlanCompBackend::with_command_channel(AlanCompConfig::default(), 16);
    let event_loop: EventLoop<'static, SmithayCompState> =
        must(EventLoop::try_new(), "create calloop event loop");
    let display: Display<SmithayCompState> = must(Display::new(), "create Wayland display");
    let mut state = SmithayCompState::new(
        display.handle(),
        event_loop.handle(),
        Arc::new(backend),
        rt.handle().clone(),
        "wayland-ctrl-queue-test".to_string(),
        "seat0",
        &InputConfig::default(),
    );

    let (mut rx, wake) = state.surface_bridge.attach_bounded_test_outbound_queue(1);
    let popup_w1 = PopupSurfaceState {
        popup_id: "p-1".to_string(),
        parent_window_id: "w-1".to_string(),
        rect: WindowRect {
            x: 10,
            y: 20,
            width: 100,
            height: 80,
        },
        visible: true,
    };
    let popup_w2 = PopupSurfaceState {
        popup_id: "p-2".to_string(),
        parent_window_id: "w-2".to_string(),
        rect: WindowRect {
            x: 30,
            y: 40,
            width: 120,
            height: 90,
        },
        visible: true,
    };

    // First message fills the capacity-1 outbound channel.
    state.send_bridge_msg(CompositorToShellMessage::PopupAnchor(popup_w2.clone()));
    assert_eq!(state.surface_bridge.pending_control_msg_count(), 0);
    assert!(!wake.load(Ordering::Acquire));

    // Subsequent lifecycle control messages queue into `pending_control_msgs` without dropping,
    // arming `outbound_drain_wake`, and `WindowRemoved(w-1)` prunes superseded `PopupAnchor(w-1)`.
    state.send_bridge_msg(CompositorToShellMessage::PopupAnchor(popup_w1));
    state.send_bridge_msg(CompositorToShellMessage::WindowRemoved {
        window_id: "w-1".to_string(),
    });
    state.send_bridge_msg(CompositorToShellMessage::WindowRemoved {
        window_id: "w-3".to_string(),
    });
    assert!(wake.load(Ordering::Acquire));
    assert_eq!(state.surface_bridge.pending_control_msg_count(), 2);

    let first = must(rx.try_recv(), "recv initial PopupAnchor(p-2)");
    assert!(first.fds.is_empty());
    assert_eq!(first.msg, CompositorToShellMessage::PopupAnchor(popup_w2));

    state.flush_pending_bridge_exports();
    let second = must(rx.try_recv(), "recv WindowRemoved(w-1)");
    assert!(second.fds.is_empty());
    assert_eq!(
        second.msg,
        CompositorToShellMessage::WindowRemoved {
            window_id: "w-1".to_string()
        }
    );

    state.flush_pending_bridge_exports();
    let third = must(rx.try_recv(), "recv WindowRemoved(w-3)");
    assert!(third.fds.is_empty());
    assert_eq!(
        third.msg,
        CompositorToShellMessage::WindowRemoved {
            window_id: "w-3".to_string()
        }
    );
    assert_eq!(state.surface_bridge.pending_control_msg_count(), 0);
}

#[test]
fn unexported_window_falls_back_above_shell_and_unexportable_commit_evicts_bridge_tile() {
    let rt = must(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build(),
        "build tokio runtime",
    );
    let (backend, _cmd_rx) = AlanCompBackend::with_command_channel(AlanCompConfig::default(), 32);
    let event_loop: EventLoop<'static, SmithayCompState> =
        must(EventLoop::try_new(), "create calloop event loop");
    let mut display: Display<SmithayCompState> = must(Display::new(), "create Wayland display");
    let mut state = SmithayCompState::new(
        display.handle(),
        event_loop.handle(),
        Arc::new(backend),
        rt.handle().clone(),
        "wayland-fallback-evict-test".to_string(),
        "seat0",
        &InputConfig::default(),
    );
    state.register_output(OutputConfig {
        name: "HEADLESS-1".to_string(),
        width: 800,
        height: 600,
        refresh_mhz: 60_000,
        logical_x: 0,
        logical_y: 0,
        scale: 1.0,
        enabled: true,
        dpms_on: Some(true),
        brightness_percent: Some(100),
    });

    let (server_sock, client_sock) = must(StdUnixStream::pair(), "create socketpair");
    must(
        display
            .handle()
            .insert_client(server_sock, Arc::new(ClientState::default())),
        "insert Wayland client",
    );

    let stop = Arc::new(AtomicBool::new(false));
    let commit_oversized = Arc::new(AtomicBool::new(false));
    let client_stop = Arc::clone(&stop);
    let client_oversized = Arc::clone(&commit_oversized);
    let client_thread = std::thread::spawn(move || {
        let conn = must(Connection::from_socket(client_sock), "from_socket");
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut app = ClientHarness::default();
        let _registry = conn.display().get_registry(&qh, ());
        must(queue.roundtrip(&mut app), "registry roundtrip");

        let compositor = app
            .compositor
            .clone()
            .unwrap_or_else(|| panic!("missing wl_compositor"));
        let shm = app.shm.clone().unwrap_or_else(|| panic!("missing wl_shm"));
        let wm_base = app
            .wm_base
            .clone()
            .unwrap_or_else(|| panic!("missing xdg_wm_base"));

        let (_shell_file, shell_pool, shell_buf) = create_solid_shm_buffer(&shm, &qh, 800, 600);
        let (_foot_file, foot_pool, foot_buf) = create_solid_shm_buffer(&shm, &qh, 320, 240);
        // Valid Wayland wl_shm buffer (64 KiB) exceeding MAX_SURFACE_DIMENSION (16_384) so
        // `extract_surface_frame_for_export` returns `None` while the toplevel stays mapped.
        let (_over_file, over_pool, over_buf) = create_solid_shm_buffer(&shm, &qh, 16_385, 1);

        let shell_surface = compositor.create_surface(&qh, ());
        let shell_xdg = wm_base.get_xdg_surface(&shell_surface, &qh, "shell");
        let shell_tl = shell_xdg.get_toplevel(&qh, "shell");
        shell_tl.set_app_id("systems.thinksmart.alan".to_string());
        shell_surface.commit();

        let foot_surface = compositor.create_surface(&qh, ());
        let foot_xdg = wm_base.get_xdg_surface(&foot_surface, &qh, "foot");
        let foot_tl = foot_xdg.get_toplevel(&qh, "foot");
        foot_tl.set_app_id("org.alan.foot".to_string());
        foot_surface.commit();

        let cfg_deadline = Instant::now() + Duration::from_secs(5);
        while (!app.shell_configured || !app.foot_configured) && Instant::now() < cfg_deadline {
            let _ = queue.roundtrip(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }
        shell_surface.attach(Some(&shell_buf), 0, 0);
        shell_surface.commit();
        foot_surface.attach(Some(&foot_buf), 0, 0);
        foot_surface.commit();
        let _ = queue.roundtrip(&mut app);

        let mut sent_oversized = false;
        let life_deadline = Instant::now() + Duration::from_secs(10);
        while !client_stop.load(Ordering::Acquire) && Instant::now() < life_deadline {
            if !sent_oversized && client_oversized.load(Ordering::Acquire) {
                foot_surface.attach(Some(&over_buf), 0, 0);
                foot_surface.commit();
                sent_oversized = true;
            }
            let _ = queue.roundtrip(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }

        foot_tl.destroy();
        foot_xdg.destroy();
        foot_surface.destroy();
        shell_tl.destroy();
        shell_xdg.destroy();
        shell_surface.destroy();
        over_buf.destroy();
        over_pool.destroy();
        foot_buf.destroy();
        foot_pool.destroy();
        shell_buf.destroy();
        shell_pool.destroy();
    });

    let map_deadline = Instant::now() + Duration::from_secs(5);
    while state.mapped_toplevels.len() < 2 && Instant::now() < map_deadline {
        pump_wayland(&mut display, &mut state);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(state.mapped_toplevels.len(), 2);

    let foot_window_id = state
        .mapped_toplevels
        .keys()
        .find(|id| !state.is_shell_window(id))
        .cloned()
        .unwrap_or_else(|| panic!("missing foot window"));
    let foot_surface = state
        .mapped_toplevels
        .get(&foot_window_id)
        .map(|tl| tl.wl_surface().clone())
        .unwrap_or_else(|| panic!("missing foot surface"));

    // 1. Attach Shell outbound queue before foot is exported: foot must remain in
    //    `stacked_render_targets()` IN FRONT OF the fullscreen Shell surface.
    let (mut rx, _wake) = state.surface_bridge.attach_bounded_test_outbound_queue(16);
    assert!(!state.is_surface_exported(&foot_surface));
    let stacked_before = state.stacked_render_targets();
    assert_eq!(stacked_before.len(), 2);
    assert_eq!(stacked_before[0].0, foot_surface);
    assert!(state.is_shell_surface(&stacked_before[1].0));

    // 2. Export foot's valid SHM frame -> foot is now bridged and suppressed from native stacking.
    state.on_toplevel_surface_commit_bridge(&foot_window_id, &foot_surface);
    let first = must(rx.try_recv(), "recv FrameReady for foot");
    assert!(matches!(first.msg, CompositorToShellMessage::FrameReady(_)));
    assert!(state.is_surface_exported(&foot_surface));
    let stacked_bridged = state.stacked_render_targets();
    assert_eq!(stacked_bridged.len(), 1);
    assert!(state.is_shell_surface(&stacked_bridged[0].0));

    // 3. Client commits an unexportable buffer (`16_385 x 1` > MAX_SURFACE_DIMENSION):
    //    alan-comp must emit `WindowRemoved` to tear down the stale Shell tile and immediately
    //    restore native rendering of `foot` in front of the fullscreen Shell.
    commit_oversized.store(true, Ordering::Release);
    let evict_deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_removed = false;
    while Instant::now() < evict_deadline {
        pump_wayland(&mut display, &mut state);
        if let Ok(item) = rx.try_recv()
            && item.msg
                == (CompositorToShellMessage::WindowRemoved {
                    window_id: foot_window_id.clone(),
                })
        {
            saw_removed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        saw_removed,
        "expected WindowRemoved when previously bridged window commits unexportable buffer"
    );
    assert!(!state.is_surface_exported(&foot_surface));
    let stacked_after = state.stacked_render_targets();
    assert_eq!(stacked_after.len(), 2);
    assert_eq!(stacked_after[0].0, foot_surface);
    assert!(state.is_shell_surface(&stacked_after[1].0));

    stop.store(true, Ordering::Release);
    while !client_thread.is_finished() {
        pump_wayland(&mut display, &mut state);
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = client_thread.join();
}
