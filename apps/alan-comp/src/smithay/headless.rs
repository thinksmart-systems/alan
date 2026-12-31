//! Headless software Wayland compositor backend (`--backend headless`).
//!
//! Binds a real Wayland `ListeningSocketSource`, registers `HEADLESS-1` (`1920x1080@60Hz`),
//! renders mapped `xdg_toplevel` and `wlr-layer-shell-v1` surfaces with [`PixmanRenderer`] (zero
//! GPU/EGL hardware required), and serves `/mnt/sys/*` over Unix-socket `aP` until `SIGTERM` or
//! `SIGINT`.

#![cfg(target_os = "linux")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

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
use smithay::wayland::shell::wlr_layer::Layer;
use tokio::runtime::Handle;

use crate::layout::OutputConfig;
use crate::smithay::state::{ClientState, SmithayCompState};
use crate::smithay::{
    SmithayRunOptions, bind_wayland_socket, install_termination_signal, shutdown_sysfs_service,
    start_sysfs_service,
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
    let target_size: Size<i32, Physical> = (
        DEFAULT_HEADLESS_WIDTH as i32,
        DEFAULT_HEADLESS_HEIGHT as i32,
    )
        .into();
    let mut offscreen = renderer
        .create_buffer(Fourcc::Argb8888, (target_size.w, target_size.h).into())
        .context("allocate Pixman offscreen image")?;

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
        socket_dir = %opts.socket_dir.display(),
        writable = opts.policy.writable,
        privileged_shell = opts.policy.privileged_shell,
        "alan-comp headless Wayland + Pixman compositor ready"
    );

    let result = (|| -> Result<()> {
        while running.load(Ordering::Acquire) {
            event_loop
                .dispatch(Some(Duration::from_millis(16)), &mut state)
                .context("dispatch headless calloop event loop")?;
            display
                .dispatch_clients(&mut state)
                .context("dispatch Wayland clients")?;
            state.drain_commands(&mut cmd_rx);
            state.pending_dpms_changes.clear();
            state.pending_mode_changes.clear();
            state.pending_brightness_changes.clear();
            state.sync_layout_to_wayland();
            render_headless_frame(&mut renderer, &mut offscreen, target_size, &state);
            state.send_frame_callbacks();
            display.flush_clients().context("flush Wayland clients")?;
        }
        Ok(())
    })();

    tracing::info!("shutting down alan-comp headless Wayland compositor");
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

    // Smithay `draw_render_elements` expects front-to-back order:
    // popups -> Overlay/Top layers -> toplevels -> Bottom/Background layers.
    let layers = state.mapped_layer_render_targets();
    let mut elements: Vec<WaylandSurfaceRenderElement<PixmanRenderer>> = Vec::new();
    for (popup_surface, rect, _) in state.mapped_popup_render_targets() {
        elements.extend(render_elements_from_surface_tree(
            renderer,
            &popup_surface,
            (
                (f64::from(rect.x) * render_scale).round() as i32,
                (f64::from(rect.y) * render_scale).round() as i32,
            ),
            render_scale,
            1.0,
            Kind::Unspecified,
        ));
    }
    for target_layer in [Layer::Overlay, Layer::Top] {
        for (layer_surface, rect, layer) in layers.iter().rev() {
            if *layer == target_layer {
                elements.extend(render_elements_from_surface_tree(
                    renderer,
                    layer_surface,
                    (
                        (f64::from(rect.x) * render_scale).round() as i32,
                        (f64::from(rect.y) * render_scale).round() as i32,
                    ),
                    render_scale,
                    1.0,
                    Kind::Unspecified,
                ));
            }
        }
    }
    for (surface, rect, _) in state.mapped_render_targets() {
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
    for target_layer in [Layer::Bottom, Layer::Background] {
        for (layer_surface, rect, layer) in layers.iter().rev() {
            if *layer == target_layer {
                elements.extend(render_elements_from_surface_tree(
                    renderer,
                    layer_surface,
                    (
                        (f64::from(rect.x) * render_scale).round() as i32,
                        (f64::from(rect.y) * render_scale).round() as i32,
                    ),
                    render_scale,
                    1.0,
                    Kind::Unspecified,
                ));
            }
        }
    }

    if let Ok(mut frame) = renderer.render(&mut target, size, Transform::Normal) {
        let _ = frame.clear(Color32F::new(0.06, 0.07, 0.09, 1.0), &[damage]);
        let _ = draw_render_elements(&mut frame, render_scale, &elements, &[damage]);
        let _ = frame.finish();
    }
}
