//! Nested Winit + GLES Wayland compositor backend (`--backend winit`).
//!
//! Opens a nested Winit window with a Smithay [`GlesRenderer`], forwards keyboard/pointer/resize
//! events into [`SmithayCompState`] (including built-in AlanOS keybindings), renders mapped
//! `xdg_toplevel` and `wlr-layer-shell-v1` surfaces, and serves `/mnt/sys/*` over Unix-socket
//! `aP`.

#![cfg(target_os = "linux")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use smithay::backend::input::{
    AbsolutePositionEvent, Event, InputEvent, KeyboardKeyEvent, PointerButtonEvent,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::draw_render_elements;
use smithay::backend::renderer::{Color32F, Frame, Renderer};
use smithay::backend::winit::{self, WinitEvent};
use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{EventLoop, Interest, Mode, PostAction};
use smithay::reexports::wayland_server::Display;
use smithay::reexports::winit::dpi::PhysicalSize;
use smithay::reexports::winit::platform::pump_events::PumpStatus;
use smithay::utils::{Rectangle, Transform};
use smithay::wayland::compositor::with_states;
use tokio::runtime::Handle;

use crate::boot::BACKDROP_CLEAR_RGBA;
use crate::layout::OutputConfig;
use crate::smithay::state::{ClientState, SmithayCompState};
use crate::smithay::{
    SmithayRunOptions, bind_wayland_socket, install_termination_signal, poll_greeter_child_exited,
    shutdown_sysfs_service, spawn_greeter_child, start_surface_bridge, start_sysfs_service,
    terminate_greeter_child,
};

const WINIT_OUTPUT_NAME: &str = "WINIT-1";
const WINIT_REFRESH_MHZ: u32 = 60_000;

/// Run the nested Winit + GLES Wayland compositor until window close or `SIGTERM`/`SIGINT`.
pub fn run(opts: SmithayRunOptions, runtime: Handle) -> Result<()> {
    let (mut winit_backend, mut winit_loop) = winit::init::<GlesRenderer>()
        .map_err(|err| anyhow::anyhow!("initialize Winit GLES backend: {err}"))?;

    let (backend, mut cmd_rx, service) = start_sysfs_service(&opts, &runtime)?;

    let mut event_loop: EventLoop<'static, SmithayCompState> =
        EventLoop::try_new().context("create calloop event loop")?;
    let loop_handle = event_loop.handle();
    let loop_signal = event_loop.get_signal();

    let mut display: Display<SmithayCompState> =
        Display::new().context("create Wayland display")?;
    let dh = display.handle();

    let listening_socket = bind_wayland_socket(opts.wayland_socket.as_deref())?;
    let wayland_socket_name = listening_socket
        .socket_name()
        .to_string_lossy()
        .into_owned();

    let mut state = SmithayCompState::new(
        dh,
        loop_handle.clone(),
        Arc::clone(&backend),
        runtime.clone(),
        wayland_socket_name.clone(),
        "winit",
        &opts.config.input,
    );
    state.set_greeter_mode(opts.greeter_cmd.is_some());

    let initial_size = winit_backend.window_size();
    let mut host_scale = winit_backend.scale_factor();
    state.register_output(OutputConfig {
        name: WINIT_OUTPUT_NAME.to_string(),
        width: initial_size.w.max(1) as u32,
        height: initial_size.h.max(1) as u32,
        refresh_mhz: WINIT_REFRESH_MHZ,
        logical_x: 0,
        logical_y: 0,
        scale: host_scale as f32,
        enabled: true,
        dpms_on: Some(true),
        brightness_percent: Some(100),
    });

    loop_handle
        .insert_source(listening_socket, move |stream, _, comp_state| {
            if let Err(err) = comp_state
                .display_handle
                .insert_client(stream, Arc::new(ClientState::default()))
            {
                tracing::warn!(error = %err, "failed to insert Wayland client");
            }
        })
        .map_err(|err| anyhow::anyhow!("register Wayland listening socket source: {err}"))?;

    let display_fd = display
        .backend()
        .poll_fd()
        .try_clone_to_owned()
        .context("clone Wayland display poll fd")?;
    loop_handle
        .insert_source(
            Generic::new(display_fd, Interest::READ, Mode::Level),
            |_, _, _| Ok(PostAction::Continue),
        )
        .map_err(|err| anyhow::anyhow!("register Wayland display poll source: {err}"))?;

    let mut bridge = start_surface_bridge(&opts, &runtime, loop_signal.clone())?;
    let mut greeter_child = spawn_greeter_child(opts.greeter_cmd.as_ref(), &wayland_socket_name)?;

    let running = Arc::new(AtomicBool::new(true));
    let signal_running = Arc::clone(&running);
    let signal_loop = loop_signal.clone();
    let signal_task = install_termination_signal(&runtime, loop_signal);
    let watcher_task = runtime.spawn(async move {
        let _ = signal_task.await;
        signal_running.store(false, Ordering::Release);
        signal_loop.wakeup();
    });

    tracing::info!(
        wayland_display = %wayland_socket_name,
        greeter_mode = opts.greeter_cmd.is_some(),
        socket_dir = ?opts.socket_dir,
        "alan-comp Winit nested Wayland compositor ready"
    );

    const FRAME_INTERVAL: Duration = Duration::from_millis(16);
    let mut next_frame_at = Instant::now();
    let result = (|| -> Result<()> {
        while running.load(Ordering::Acquire) {
            if let Some(status) = poll_greeter_child_exited(&mut greeter_child) {
                tracing::info!(?status, "greeter child exited; stopping Winit compositor");
                if !status.success() {
                    anyhow::bail!("greeter child exited abnormally: {status}");
                }
                break;
            }
            let mut close_requested = false;
            let status = winit_loop.dispatch_new_events(|event| match event {
                WinitEvent::Resized { size, scale_factor } => {
                    host_scale = scale_factor;
                    let current_scale = state
                        .outputs
                        .get(WINIT_OUTPUT_NAME)
                        .map(|o| o.current_scale().fractional_scale().max(0.25) as f32)
                        .unwrap_or(scale_factor as f32);
                    state.register_output(OutputConfig {
                        name: WINIT_OUTPUT_NAME.to_string(),
                        width: size.w.max(1) as u32,
                        height: size.h.max(1) as u32,
                        refresh_mhz: WINIT_REFRESH_MHZ,
                        logical_x: 0,
                        logical_y: 0,
                        scale: current_scale,
                        enabled: true,
                        dpms_on: Some(true),
                        brightness_percent: Some(100),
                    });
                }
                WinitEvent::Input(input_event) => match input_event {
                    InputEvent::Keyboard { event } => {
                        state.handle_keyboard_input(
                            event.key_code(),
                            event.state(),
                            event.time_msec(),
                        );
                    }
                    InputEvent::PointerMotionAbsolute { event } => {
                        let effective_scale = state
                            .outputs
                            .get(WINIT_OUTPUT_NAME)
                            .map(|o| o.current_scale().fractional_scale().max(0.25))
                            .unwrap_or(host_scale);
                        let win_size = winit_backend.window_size();
                        let pos = event.position_transformed((win_size.w, win_size.h).into());
                        let logical = (pos.x / effective_scale, pos.y / effective_scale).into();
                        state.handle_pointer_motion_absolute(logical, event.time_msec());
                    }
                    InputEvent::PointerButton { event } => {
                        state.handle_pointer_button(
                            event.button_code(),
                            event.state(),
                            event.time_msec(),
                        );
                    }
                    InputEvent::PointerAxis { event } => {
                        state.handle_pointer_axis_event(&event);
                    }
                    _ => {}
                },
                WinitEvent::CloseRequested => {
                    close_requested = true;
                }
                WinitEvent::Focus(_) | WinitEvent::Redraw => {}
            });

            if close_requested || matches!(status, PumpStatus::Exit(_)) {
                break;
            }

            let wait = next_frame_at
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(8));
            event_loop
                .dispatch(Some(wait), &mut state)
                .context("dispatch winit calloop event loop")?;
            display
                .dispatch_clients(&mut state)
                .context("dispatch Wayland clients")?;
            state.drain_commands(&mut cmd_rx);
            if let Some(ref mut bridge_server) = bridge {
                state.drain_surface_bridge(bridge_server);
            }
            state.pending_dpms_changes.clear();
            for (output_name, width, height, _refresh_mhz) in
                std::mem::take(&mut state.pending_mode_changes)
            {
                if output_name != WINIT_OUTPUT_NAME || width == 0 || height == 0 {
                    continue;
                }
                let _ = winit_backend
                    .window()
                    .request_inner_size(PhysicalSize::new(width, height));
                let actual = winit_backend.window_size();
                let current_scale = state
                    .outputs
                    .get(WINIT_OUTPUT_NAME)
                    .map(|o| o.current_scale().fractional_scale().max(0.25) as f32)
                    .unwrap_or(host_scale as f32);
                state.register_output(OutputConfig {
                    name: WINIT_OUTPUT_NAME.to_string(),
                    width: actual.w.max(1) as u32,
                    height: actual.h.max(1) as u32,
                    refresh_mhz: WINIT_REFRESH_MHZ,
                    logical_x: 0,
                    logical_y: 0,
                    scale: current_scale,
                    enabled: true,
                    dpms_on: Some(true),
                    brightness_percent: Some(100),
                });
            }
            state.pending_brightness_changes.clear();
            state.sync_layout_to_wayland();

            let now = Instant::now();
            if now >= next_frame_at {
                let render_scale = state
                    .outputs
                    .get(WINIT_OUTPUT_NAME)
                    .map(|o| o.current_scale().fractional_scale().max(0.25))
                    .unwrap_or(host_scale);
                match &state.cursor_status {
                    CursorImageStatus::Named(_) => winit_backend.window().set_cursor_visible(true),
                    CursorImageStatus::Hidden | CursorImageStatus::Surface(_) => {
                        winit_backend.window().set_cursor_visible(false);
                    }
                }
                let size = winit_backend.window_size();
                let damage = Rectangle::from_size(size);
                {
                    let (renderer, mut framebuffer) = winit_backend
                        .bind()
                        .map_err(|err| anyhow::anyhow!("bind Winit EGL framebuffer: {err}"))?;
                    // Smithay `draw_render_elements` expects cursor first, then canonical front-to-back order.
                    let mut elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = Vec::new();
                    if let CursorImageStatus::Surface(cursor_surface) = &state.cursor_status {
                        let hotspot = with_states(cursor_surface, |states| {
                            states
                                .data_map
                                .get::<CursorImageSurfaceData>()
                                .and_then(|mutex| mutex.lock().ok())
                                .map(|attrs| attrs.hotspot)
                                .unwrap_or_default()
                        });
                        let cx = ((state.pointer_location.x - f64::from(hotspot.x)) * render_scale)
                            .round() as i32;
                        let cy = ((state.pointer_location.y - f64::from(hotspot.y)) * render_scale)
                            .round() as i32;
                        elements.extend(render_elements_from_surface_tree(
                            renderer,
                            cursor_surface,
                            (cx, cy),
                            render_scale,
                            1.0,
                            Kind::Unspecified,
                        ));
                    }
                    for (surface, rect, _) in state.stacked_render_targets() {
                        elements.extend(render_elements_from_surface_tree(
                            renderer,
                            &surface,
                            (
                                (f64::from(rect.x) * render_scale).round() as i32,
                                (f64::from(rect.y) * render_scale).round() as i32,
                            ),
                            render_scale,
                            1.0,
                            Kind::Unspecified,
                        ));
                    }

                    if let Ok(mut frame) =
                        renderer.render(&mut framebuffer, size, Transform::Flipped180)
                    {
                        let _ = frame.clear(Color32F::from(BACKDROP_CLEAR_RGBA), &[damage]);
                        let _ =
                            draw_render_elements(&mut frame, render_scale, &elements, &[damage]);
                        let _ = frame.finish();
                    }
                }

                state.send_frame_callbacks();
                if let Err(err) = winit_backend.submit(Some(&[damage])) {
                    tracing::warn!(error = ?err, "failed to submit Winit frame");
                }
                next_frame_at = now + FRAME_INTERVAL;
            }
            display.flush_clients().context("flush Wayland clients")?;
        }
        Ok(())
    })();

    tracing::info!("shutting down alan-comp Winit Wayland compositor");
    terminate_greeter_child(&mut greeter_child);
    if let Some(bridge_server) = bridge {
        bridge_server.shutdown(&runtime);
    }
    shutdown_sysfs_service(&runtime, watcher_task, service);
    result
}
