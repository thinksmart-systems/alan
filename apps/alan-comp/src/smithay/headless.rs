//! Headless software Wayland compositor backend (`--backend headless`).
//!
//! Binds a real Wayland `ListeningSocketSource`, registers `HEADLESS-1` (`1920x1080@60Hz`),
//! renders mapped `xdg_toplevel` and `wlr-layer-shell-v1` surfaces with [`PixmanRenderer`] (zero
//! GPU/EGL hardware required), and serves `/mnt/sys/*` over Unix-socket `aP` until `SIGTERM` or
//! `SIGINT`.

#![cfg(target_os = "linux")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::pixman::PixmanRenderer;
use smithay::backend::renderer::utils::draw_render_elements;
use smithay::backend::renderer::{Bind, Color32F, Frame, Offscreen, Renderer};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{EventLoop, Interest, Mode, PostAction};
use smithay::reexports::wayland_server::Display;
use smithay::utils::{Physical, Rectangle, Size, Transform};
use tokio::runtime::Handle;

use crate::boot::BACKDROP_CLEAR_RGBA;
use crate::layout::OutputConfig;
use crate::smithay::state::{ClientState, SmithayCompState};
use crate::smithay::{
    SmithayRunOptions, bind_wayland_socket, install_termination_signal, poll_greeter_child_exited,
    shutdown_sysfs_service, spawn_greeter_child, start_surface_bridge, start_sysfs_service,
    terminate_greeter_child,
};
use crate::state::{
    DEFAULT_HEADLESS_HEIGHT, DEFAULT_HEADLESS_OUTPUT, DEFAULT_HEADLESS_REFRESH_MHZ,
    DEFAULT_HEADLESS_WIDTH,
};

/// Run the headless Wayland + Pixman compositor until `SIGTERM`/`SIGINT`.
pub fn run(opts: SmithayRunOptions, runtime: Handle) -> Result<()> {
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
        "headless",
        &opts.config.input,
    );
    state.set_greeter_mode(opts.greeter_cmd.is_some());

    state.register_output(OutputConfig {
        name: DEFAULT_HEADLESS_OUTPUT.to_string(),
        width: DEFAULT_HEADLESS_WIDTH,
        height: DEFAULT_HEADLESS_HEIGHT,
        refresh_mhz: DEFAULT_HEADLESS_REFRESH_MHZ,
        logical_x: 0,
        logical_y: 0,
        scale: 1.0,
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

    let mut renderer = PixmanRenderer::new().context("initialize Pixman software renderer")?;
    let mut target_size: Size<i32, Physical> = (
        DEFAULT_HEADLESS_WIDTH as i32,
        DEFAULT_HEADLESS_HEIGHT as i32,
    )
        .into();
    let mut offscreen = renderer
        .create_buffer(Fourcc::Argb8888, (target_size.w, target_size.h).into())
        .context("allocate Pixman offscreen image")?;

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
        writable = opts.policy.writable,
        privileged_shell = opts.policy.privileged_shell,
        "alan-comp headless Wayland + Pixman compositor ready"
    );

    const FRAME_INTERVAL: Duration = Duration::from_millis(16);
    let mut next_frame_at = Instant::now();
    let result = (|| -> Result<()> {
        while running.load(Ordering::Acquire) {
            if let Some(status) = poll_greeter_child_exited(&mut greeter_child) {
                tracing::info!(
                    ?status,
                    "greeter child exited; stopping headless compositor"
                );
                if !status.success() {
                    anyhow::bail!("greeter child exited abnormally: {status}");
                }
                break;
            }
            let wait = next_frame_at.saturating_duration_since(Instant::now());
            event_loop
                .dispatch(Some(wait), &mut state)
                .context("dispatch headless calloop event loop")?;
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
                if output_name != DEFAULT_HEADLESS_OUTPUT || width == 0 || height == 0 {
                    continue;
                }
                let new_size: Size<i32, Physical> = (width as i32, height as i32).into();
                if new_size == target_size {
                    continue;
                }
                match renderer.create_buffer(Fourcc::Argb8888, (new_size.w, new_size.h).into()) {
                    Ok(new_offscreen) => {
                        offscreen = new_offscreen;
                        target_size = new_size;
                    }
                    Err(err) => {
                        tracing::warn!(
                            width,
                            height,
                            error = ?err,
                            "failed to reallocate headless Pixman offscreen buffer"
                        );
                    }
                }
            }
            state.pending_brightness_changes.clear();
            state.sync_layout_to_wayland();
            let now = Instant::now();
            if now >= next_frame_at {
                render_headless_frame(&mut renderer, &mut offscreen, target_size, &state);
                state.send_frame_callbacks();
                next_frame_at = now + FRAME_INTERVAL;
            }
            display.flush_clients().context("flush Wayland clients")?;
        }
        Ok(())
    })();

    tracing::info!("shutting down alan-comp headless Wayland compositor");
    terminate_greeter_child(&mut greeter_child);
    if let Some(bridge_server) = bridge {
        bridge_server.shutdown(&runtime);
    }
    shutdown_sysfs_service(&runtime, watcher_task, service);
    result
}

fn render_headless_frame(
    renderer: &mut PixmanRenderer,
    offscreen: &mut smithay::reexports::pixman::Image<'static, 'static>,
    size: Size<i32, Physical>,
    state: &SmithayCompState,
) {
    let render_scale = state
        .outputs
        .get(DEFAULT_HEADLESS_OUTPUT)
        .map(|o| o.current_scale().fractional_scale().max(0.25))
        .unwrap_or(1.0);
    let damage = Rectangle::from_size(size);
    let Ok(mut target) = renderer.bind(offscreen) else {
        return;
    };

    // Smithay `draw_render_elements` expects canonical front-to-back stacking order.
    let mut elements: Vec<WaylandSurfaceRenderElement<PixmanRenderer>> = Vec::new();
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

    if let Ok(mut frame) = renderer.render(&mut target, size, Transform::Normal) {
        let _ = frame.clear(Color32F::from(BACKDROP_CLEAR_RGBA), &[damage]);
        let _ = draw_render_elements(&mut frame, render_scale, &elements, &[damage]);
        let _ = frame.finish();
    }
}
