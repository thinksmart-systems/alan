//! Native Linux KMS/DRM + `libinput` + `libseat` compositor backend (`--backend drm`).
//!
//! Initializes `LibSeatSession`, `UdevBackend`, `LibinputInputBackend`, primary DRM/GBM device,
//! `EGLDisplay` + `EGLContext` + `GlesRenderer`, and `DrmOutputManager`, syncing connector
//! hotplug events and physical HID input with [`SmithayCompState`] and [`crate::AlanCompBackend`].
//! Fails closed with descriptive errors when no seat or DRM device is available (e.g. headless CI).

#![cfg(target_os = "linux")]

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use smithay::backend::allocator::Fourcc;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::drm::compositor::{FrameError, FrameFlags, PrimaryPlaneElement};
use smithay::backend::drm::exporter::gbm::GbmFramebufferExporter;
use smithay::backend::drm::output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements};
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmEvent, DrmNode};
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::element::{Id, Kind, render_elements};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::CommitCounter;
use smithay::backend::renderer::{Color32F, ImportDma};
use smithay::backend::session::libseat::LibSeatSession;
use smithay::backend::session::{Event as SessionEvent, Session};
use smithay::backend::udev::{self, UdevBackend, UdevEvent};
use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
use smithay::output::Output;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{EventLoop, Interest, Mode, PostAction};
use smithay::reexports::drm::control::{Device as ControlDevice, connector, crtc};
use smithay::reexports::input::Libinput;
use smithay::reexports::rustix::fs::OFlags;
use smithay::reexports::wayland_server::Display;
use smithay::utils::{DeviceFd, Rectangle};
use smithay::wayland::compositor::with_states;
use tokio::runtime::Handle;

use crate::boot::{BACKDROP_CLEAR_RGBA, PlymouthHandover};
use crate::layout::OutputConfig;
use crate::smithay::helpers::{
    apply_sysfs_backlight_percent, dispatch_libinput_event, rect_intersects_output,
};
use crate::smithay::session_lock::output_logical_rect;
use crate::smithay::state::{ClientState, SmithayCompState};
use crate::smithay::{
    SmithayRunOptions, bind_wayland_socket, install_termination_signal, poll_greeter_child_exited,
    shutdown_sysfs_service, spawn_greeter_child, start_surface_bridge, start_sysfs_service,
    terminate_greeter_child,
};

type GbmDrmOutputManager = DrmOutputManager<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    (),
    DrmDeviceFd,
>;
type GbmDrmOutput =
    DrmOutput<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, (), DrmDeviceFd>;

const SUPPORTED_COLOR_FORMATS: [Fourcc; 2] = [Fourcc::Argb8888, Fourcc::Xrgb8888];

render_elements! {
    DrmRenderElement<=GlesRenderer>;
    Surface=WaylandSurfaceRenderElement<GlesRenderer>,
    Cursor=SolidColorRenderElement,
}

struct ActiveCrtc {
    output_name: String,
    connector: connector::Handle,
    drm_output: GbmDrmOutput,
    active_mode: (u32, u32, u32),
    dpms_on: bool,
    waiting_for_vblank: bool,
    next_empty_frame_cb_at: Instant,
}

fn crtc_refresh_interval(refresh_mhz: u32) -> Duration {
    Duration::from_secs_f64(1_000.0 / f64::from(refresh_mhz.max(1_000)))
        .clamp(Duration::from_millis(4), Duration::from_millis(100))
}

struct DrmGpuRuntime {
    output_manager: GbmDrmOutputManager,
    renderer: GlesRenderer,
    active_crtcs: HashMap<crtc::Handle, ActiveCrtc>,
    cursor_element_id: Id,
    session_paused: bool,
}

/// Run the native Linux DRM/KMS + `libinput` + `libseat` compositor until `SIGTERM`/`SIGINT`.
pub fn run(opts: SmithayRunOptions, runtime: Handle) -> Result<()> {
    let mut plymouth = PlymouthHandover::new(opts.plymouth_handover);
    plymouth.on_drm_startup();

    let (mut session, session_notifier) = LibSeatSession::new()
        .context("initialize libseat session (DRM backend requires an active seat/logind)")?;
    let seat_name = session.seat();

    let primary_gpu_path = udev::primary_gpu(&seat_name)
        .context("query udev for primary DRM GPU")?
        .ok_or_else(|| anyhow::anyhow!("no primary DRM GPU found on seat '{seat_name}'"))?;

    let (drm_fd, drm_device, drm_notifier) = open_drm_device(&mut session, &primary_gpu_path)?;
    let gbm = GbmDevice::new(drm_fd.clone()).context("create GBM device from DRM fd")?;
    let egl_display = create_egl_display(gbm.clone())?;
    let egl_context = EGLContext::new(&egl_display).context("create EGL context")?;
    let renderer = create_gles_renderer(egl_context)?;

    let allocator = GbmAllocator::new(
        gbm.clone(),
        GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
    );
    let drm_node = DrmNode::from_file(&drm_fd).ok();
    let exporter = GbmFramebufferExporter::new(gbm.clone(), drm_node);
    let renderer_formats: Vec<_> = renderer.dmabuf_formats().into_iter().collect();
    let output_manager = DrmOutputManager::new(
        drm_device,
        allocator,
        exporter,
        Some(gbm),
        SUPPORTED_COLOR_FORMATS,
        renderer_formats.clone(),
    );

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
        dh.clone(),
        loop_handle.clone(),
        Arc::clone(&backend),
        runtime.clone(),
        wayland_socket_name.clone(),
        &seat_name,
        &opts.config.input,
    );
    state.set_greeter_mode(opts.greeter_cmd.is_some());

    let dmabuf_global = state
        .dmabuf_state
        .create_global::<SmithayCompState>(&dh, renderer_formats);
    state.dmabuf_global = Some(dmabuf_global);

    let mut gpu = DrmGpuRuntime {
        output_manager,
        renderer,
        active_crtcs: HashMap::new(),
        cursor_element_id: Id::new(),
        session_paused: false,
    };

    sync_drm_connectors(&mut gpu, &mut state)?;

    // Register Wayland socket + display poll fd.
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

    // Register libinput HID event source.
    let mut libinput_ctx =
        Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    libinput_ctx
        .udev_assign_seat(&seat_name)
        .map_err(|()| anyhow::anyhow!("assign libinput seat '{seat_name}'"))?;
    let libinput_backend = LibinputInputBackend::new(libinput_ctx.clone());
    loop_handle
        .insert_source(libinput_backend, move |event, _, comp_state| {
            dispatch_libinput_event(comp_state, event);
        })
        .map_err(|err| anyhow::anyhow!("register libinput source: {err}"))?;

    // Track pending hotplug / session / vblank flags updated from calloop callbacks.
    let rescan_connectors = Arc::new(AtomicBool::new(false));
    let udev_rescan = Arc::clone(&rescan_connectors);
    let udev_backend = UdevBackend::new(&seat_name).context("create udev backend")?;
    loop_handle
        .insert_source(udev_backend, move |event, _, _| match event {
            UdevEvent::Added { .. } | UdevEvent::Changed { .. } | UdevEvent::Removed { .. } => {
                udev_rescan.store(true, Ordering::Release);
            }
        })
        .map_err(|err| anyhow::anyhow!("register udev source: {err}"))?;

    let session_pause_flag = Arc::new(AtomicBool::new(false));
    let session_resume_flag = Arc::new(AtomicBool::new(false));
    let pause_cb = Arc::clone(&session_pause_flag);
    let resume_cb = Arc::clone(&session_resume_flag);
    let mut libinput_session_ctx = libinput_ctx;
    loop_handle
        .insert_source(session_notifier, move |event, _, _| match event {
            SessionEvent::PauseSession => {
                libinput_session_ctx.suspend();
                pause_cb.store(true, Ordering::Release);
            }
            SessionEvent::ActivateSession => {
                if let Err(()) = libinput_session_ctx.resume() {
                    tracing::warn!("failed to resume libinput after VT reactivation");
                }
                resume_cb.store(true, Ordering::Release);
            }
        })
        .map_err(|err| anyhow::anyhow!("register libseat notifier source: {err}"))?;

    let vblank_queue = Arc::new(std::sync::Mutex::new(Vec::<crtc::Handle>::new()));
    let vblank_cb = Arc::clone(&vblank_queue);
    loop_handle
        .insert_source(drm_notifier, move |event, _, _| match event {
            DrmEvent::VBlank(crtc_handle) => {
                if let Ok(mut pending) = vblank_cb.lock() {
                    pending.push(crtc_handle);
                }
            }
            DrmEvent::Error(err) => {
                tracing::warn!(error = %err, "DRM device event error");
            }
        })
        .map_err(|err| anyhow::anyhow!("register DRM notifier source: {err}"))?;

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
        seat = %seat_name,
        gpu = %primary_gpu_path.display(),
        greeter_mode = opts.greeter_cmd.is_some(),
        socket_dir = ?opts.socket_dir,
        "alan-comp DRM/KMS Wayland compositor ready"
    );

    let result = (|| -> Result<()> {
        while running.load(Ordering::Acquire) {
            if let Some(status) = poll_greeter_child_exited(&mut greeter_child) {
                tracing::info!(?status, "greeter child exited; stopping DRM compositor");
                if !status.success() {
                    anyhow::bail!("greeter child exited abnormally: {status}");
                }
                break;
            }
            event_loop
                .dispatch(Some(Duration::from_millis(16)), &mut state)
                .context("dispatch DRM calloop event loop")?;

            if let Some(vt) = state.pending_vt_switch.take()
                && let Err(err) = session.change_vt(vt)
            {
                tracing::warn!(vt, error = %err, "libseat change_vt failed");
            }

            if session_pause_flag.swap(false, Ordering::AcqRel) {
                gpu.session_paused = true;
                gpu.output_manager.pause();
            }
            if session_resume_flag.swap(false, Ordering::AcqRel) {
                gpu.session_paused = false;
                if let Err(err) = gpu.output_manager.activate(false) {
                    tracing::warn!(error = %err, "failed to reactivate DRM device");
                } else {
                    for active in gpu.active_crtcs.values_mut() {
                        active.waiting_for_vblank = false;
                    }
                }
                rescan_connectors.store(true, Ordering::Release);
            }
            if rescan_connectors.swap(false, Ordering::AcqRel)
                && !gpu.session_paused
                && let Err(err) = sync_drm_connectors(&mut gpu, &mut state)
            {
                tracing::warn!(error = %err, "failed to rescan DRM connectors");
            }

            let mut completed_outputs: Vec<String> = Vec::new();
            if let Ok(mut pending) = vblank_queue.lock() {
                for crtc_handle in pending.drain(..) {
                    if let Some(active) = gpu.active_crtcs.get_mut(&crtc_handle) {
                        let _ = active.drm_output.frame_submitted();
                        active.waiting_for_vblank = false;
                        active.next_empty_frame_cb_at =
                            Instant::now() + crtc_refresh_interval(active.active_mode.2);
                        if !gpu.session_paused && active.dpms_on {
                            completed_outputs.push(active.output_name.clone());
                        }
                    }
                }
            }

            display
                .dispatch_clients(&mut state)
                .context("dispatch Wayland clients")?;
            state.drain_commands(&mut cmd_rx);
            if let Some(ref mut bridge_server) = bridge {
                state.drain_surface_bridge(bridge_server);
            }
            apply_pending_dpms_changes(&mut gpu, &mut state);
            apply_pending_mode_changes(&mut gpu, &mut state);
            apply_pending_brightness_changes(&gpu, &mut state);
            state.sync_layout_to_wayland();

            if !gpu.session_paused {
                if !completed_outputs.is_empty() {
                    plymouth.on_first_frame_presented();
                }
                for output_name in completed_outputs {
                    state.send_frame_callbacks_for_output(&output_name);
                }
                if render_drm_outputs(&mut gpu, &state) {
                    plymouth.on_first_frame_presented();
                }
            }

            display.flush_clients().context("flush Wayland clients")?;
        }
        Ok(())
    })();

    tracing::info!("shutting down alan-comp DRM/KMS Wayland compositor");
    terminate_greeter_child(&mut greeter_child);
    if let Some(bridge_server) = bridge {
        bridge_server.shutdown(&runtime);
    }
    shutdown_sysfs_service(&runtime, watcher_task, service);
    result
}

fn open_drm_device(
    session: &mut LibSeatSession,
    path: &Path,
) -> Result<(
    DrmDeviceFd,
    DrmDevice,
    smithay::backend::drm::DrmDeviceNotifier,
)> {
    let fd = session
        .open(
            path,
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
        )
        .map_err(|err| anyhow::anyhow!("open DRM device {} via libseat: {err}", path.display()))?;
    let device_fd = DrmDeviceFd::new(DeviceFd::from(fd));
    let (device, notifier) = DrmDevice::new(device_fd.clone(), true)
        .with_context(|| format!("initialize DRM device {}", path.display()))?;
    Ok((device_fd, device, notifier))
}

#[allow(
    unsafe_code,
    reason = "Smithay EGLDisplay::new is marked unsafe for native GBM display lifetime guarantees"
)]
fn create_egl_display(gbm: GbmDevice<DrmDeviceFd>) -> Result<EGLDisplay> {
    // SAFETY: `gbm` is a valid, freshly opened GBM device backed by a ref-counted `DrmDeviceFd`
    // and Smithay owns the native handle inside `EGLDisplay`.
    unsafe { EGLDisplay::new(gbm) }.context("create EGLDisplay from GBM device")
}

#[allow(
    unsafe_code,
    reason = "Smithay GlesRenderer::new is marked unsafe for EGL context validity guarantees"
)]
fn create_gles_renderer(context: EGLContext) -> Result<GlesRenderer> {
    // SAFETY: `context` was just created from a valid `EGLDisplay` on this thread and is owned
    // exclusively by the returned `GlesRenderer`.
    unsafe { GlesRenderer::new(context) }.context("create GlesRenderer from EGLContext")
}

fn sync_drm_connectors(gpu: &mut DrmGpuRuntime, state: &mut SmithayCompState) -> Result<()> {
    let resources = gpu
        .output_manager
        .device()
        .resource_handles()
        .context("query DRM resource handles")?;

    let mut seen_crtcs: HashSet<crtc::Handle> = HashSet::new();
    let mut logical_x: i32 = 0;

    for &conn_handle in resources.connectors() {
        let Ok(info) = gpu.output_manager.device().get_connector(conn_handle, true) else {
            continue;
        };
        if info.state() != connector::State::Connected {
            continue;
        }
        let Some(&mode) = info
            .modes()
            .iter()
            .find(|m| {
                m.mode_type()
                    .contains(smithay::reexports::drm::control::ModeTypeFlags::PREFERRED)
            })
            .or_else(|| info.modes().first())
        else {
            continue;
        };

        let Some(crtc_handle) =
            choose_crtc_for_connector(gpu.output_manager.device(), &resources, &info, &seen_crtcs)
        else {
            continue;
        };
        seen_crtcs.insert(crtc_handle);

        let name = format!("{}-{}", info.interface().as_str(), info.interface_id());
        let (pref_w, pref_h) = mode.size();
        let pref_refresh_mhz = mode.vrefresh().saturating_mul(1000).max(1);

        // If this CRTC was previously driving a different connector, tear down the old output first.
        let crtc_reassigned = gpu.active_crtcs.get(&crtc_handle).is_some_and(|existing| {
            existing.connector != conn_handle || existing.output_name != name
        });
        if crtc_reassigned && let Some(old) = gpu.active_crtcs.remove(&crtc_handle) {
            state.remove_output(&old.output_name);
        }

        // Preserve active mode, scale, and DPMS state for surviving same-connector CRTCs.
        let (width, height, refresh_mhz, scale, dpms_on) =
            if let Some(existing) = gpu.active_crtcs.get(&crtc_handle) {
                let preserved_scale = state
                    .outputs
                    .get(&name)
                    .map(|out| out.current_scale().fractional_scale() as f32)
                    .unwrap_or(1.0);
                (
                    existing.active_mode.0,
                    existing.active_mode.1,
                    existing.active_mode.2,
                    preserved_scale,
                    existing.dpms_on,
                )
            } else {
                (
                    u32::from(pref_w).max(1),
                    u32::from(pref_h).max(1),
                    pref_refresh_mhz,
                    1.0,
                    true,
                )
            };

        state.register_output(OutputConfig {
            name: name.clone(),
            width,
            height,
            refresh_mhz,
            logical_x,
            logical_y: 0,
            scale,
            enabled: true,
            dpms_on: Some(dpms_on),
            brightness_percent: None,
        });
        let logical_w = (f64::from(width) / f64::from(scale.max(0.25)))
            .round()
            .max(1.0) as i32;
        logical_x = logical_x.saturating_add(logical_w);

        if !gpu.active_crtcs.contains_key(&crtc_handle)
            && let Some(smithay_output) = state.outputs.get(&name).cloned()
        {
            match init_crtc_output(gpu, crtc_handle, mode, conn_handle, &smithay_output) {
                Ok(drm_output) => {
                    gpu.active_crtcs.insert(
                        crtc_handle,
                        ActiveCrtc {
                            output_name: name,
                            connector: conn_handle,
                            drm_output,
                            active_mode: (width, height, refresh_mhz),
                            dpms_on,
                            waiting_for_vblank: false,
                            next_empty_frame_cb_at: Instant::now(),
                        },
                    );
                }
                Err(err) => {
                    tracing::warn!(output = %name, error = %err, "failed to initialize DRM CRTC output");
                    state.remove_output(&name);
                }
            }
        }
    }

    let removed_crtcs: Vec<crtc::Handle> = gpu
        .active_crtcs
        .keys()
        .copied()
        .filter(|handle| !seen_crtcs.contains(handle))
        .collect();
    for crtc_handle in removed_crtcs {
        if let Some(removed) = gpu.active_crtcs.remove(&crtc_handle) {
            state.remove_output(&removed.output_name);
        }
    }

    Ok(())
}

fn choose_crtc_for_connector(
    device: &DrmDevice,
    resources: &smithay::reexports::drm::control::ResourceHandles,
    connector_info: &connector::Info,
    used_crtcs: &HashSet<crtc::Handle>,
) -> Option<crtc::Handle> {
    if let Some(enc_handle) = connector_info.current_encoder()
        && let Ok(enc) = device.get_encoder(enc_handle)
        && let Some(crtc_handle) = enc.crtc()
        && !used_crtcs.contains(&crtc_handle)
    {
        return Some(crtc_handle);
    }
    for &enc_handle in connector_info.encoders() {
        let Ok(enc) = device.get_encoder(enc_handle) else {
            continue;
        };
        for crtc_handle in resources.filter_crtcs(enc.possible_crtcs()) {
            if !used_crtcs.contains(&crtc_handle) {
                return Some(crtc_handle);
            }
        }
    }
    None
}

fn init_crtc_output(
    gpu: &mut DrmGpuRuntime,
    crtc_handle: crtc::Handle,
    mode: smithay::reexports::drm::control::Mode,
    connector: connector::Handle,
    output: &Output,
) -> Result<GbmDrmOutput> {
    let empty_elements: DrmOutputRenderElements<GlesRenderer, DrmRenderElement> =
        DrmOutputRenderElements::new();
    gpu.output_manager
        .initialize_output(
            crtc_handle,
            mode,
            &[connector],
            output,
            None,
            &mut gpu.renderer,
            &empty_elements,
        )
        .map_err(|err| anyhow::anyhow!("initialize DRM output for CRTC {crtc_handle:?}: {err}"))
}

struct DrmOutputViewport {
    origin_x: i32,
    origin_y: i32,
    logical_w: i32,
    logical_h: i32,
    scale: f64,
}

impl DrmOutputViewport {
    fn for_output(state: &SmithayCompState, output_name: &str) -> Self {
        match state.outputs.get(output_name) {
            Some(output) => {
                let (origin_x, origin_y, log_w, log_h) = output_logical_rect(output);
                Self {
                    origin_x,
                    origin_y,
                    logical_w: log_w as i32,
                    logical_h: log_h as i32,
                    scale: output.current_scale().fractional_scale().max(0.25),
                }
            }
            None => Self {
                origin_x: 0,
                origin_y: 0,
                logical_w: 1920,
                logical_h: 1080,
                scale: 1.0,
            },
        }
    }
}

/// Render all active DRM outputs and return `true` if any output already had a presented
/// frame with no new damage (`FrameError::EmptyFrame`).
fn render_drm_outputs(gpu: &mut DrmGpuRuntime, state: &SmithayCompState) -> bool {
    let mut empty_frame_presented = false;
    let stacked = state.stacked_render_targets();
    for active in gpu.active_crtcs.values_mut() {
        if !active.dpms_on || active.waiting_for_vblank {
            continue;
        }
        let vp = DrmOutputViewport::for_output(state, &active.output_name);

        // Smithay `DrmOutput::render_frame` expects cursor first, then canonical front-to-back order.
        let mut elements: Vec<DrmRenderElement> = Vec::new();
        append_drm_cursor_elements(
            &mut elements,
            &mut gpu.renderer,
            &gpu.cursor_element_id,
            state,
            &vp,
        );
        for (surface, rect, owner_output) in &stacked {
            if owner_output
                .as_deref()
                .is_some_and(|owner| owner != active.output_name)
            {
                continue;
            }
            append_drm_surface_if_visible(&mut elements, &mut gpu.renderer, surface, *rect, &vp);
        }

        match active.drm_output.render_frame(
            &mut gpu.renderer,
            &elements,
            BACKDROP_CLEAR_RGBA,
            FrameFlags::DEFAULT,
        ) {
            Ok(render_result) => {
                if render_result.needs_sync()
                    && let PrimaryPlaneElement::Swapchain(elem) = render_result.primary_element
                    && let Err(err) = elem.sync.wait()
                {
                    tracing::debug!(
                        output = %active.output_name,
                        error = ?err,
                        "DRM primary plane sync wait interrupted"
                    );
                }
                match active.drm_output.queue_frame(()) {
                    Ok(()) => active.waiting_for_vblank = true,
                    Err(FrameError::EmptyFrame) => {
                        empty_frame_presented = true;
                        let now = Instant::now();
                        if now >= active.next_empty_frame_cb_at {
                            state.send_frame_callbacks_for_output(&active.output_name);
                            active.next_empty_frame_cb_at =
                                now + crtc_refresh_interval(active.active_mode.2);
                        }
                    }
                    Err(err) => {
                        tracing::debug!(
                            output = %active.output_name,
                            error = %err,
                            "DRM queue_frame skipped"
                        );
                    }
                }
            }
            Err(err) => {
                tracing::debug!(
                    output = %active.output_name,
                    error = %err,
                    "DRM render_frame failed"
                );
            }
        }
    }
    empty_frame_presented
}

fn append_drm_surface_if_visible(
    elements: &mut Vec<DrmRenderElement>,
    renderer: &mut GlesRenderer,
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    rect: alan_sysfs::WindowRect,
    vp: &DrmOutputViewport,
) {
    let local_x = rect.x.saturating_sub(vp.origin_x);
    let local_y = rect.y.saturating_sub(vp.origin_y);
    if !rect_intersects_output(
        local_x,
        local_y,
        rect.width,
        rect.height,
        vp.logical_w,
        vp.logical_h,
    ) {
        return;
    }
    let phys_x = (f64::from(local_x) * vp.scale).round() as i32;
    let phys_y = (f64::from(local_y) * vp.scale).round() as i32;
    elements.extend(
        render_elements_from_surface_tree::<GlesRenderer, WaylandSurfaceRenderElement<GlesRenderer>>(
            renderer,
            surface,
            (phys_x, phys_y),
            vp.scale,
            1.0,
            Kind::Unspecified,
        )
        .into_iter()
        .map(DrmRenderElement::Surface),
    );
}

fn append_drm_cursor_elements(
    elements: &mut Vec<DrmRenderElement>,
    renderer: &mut GlesRenderer,
    cursor_id: &Id,
    state: &SmithayCompState,
    vp: &DrmOutputViewport,
) {
    let local_x = state.pointer_location.x - f64::from(vp.origin_x);
    let local_y = state.pointer_location.y - f64::from(vp.origin_y);
    match &state.cursor_status {
        CursorImageStatus::Hidden => {}
        CursorImageStatus::Surface(cursor_surface) => {
            let hotspot = with_states(cursor_surface, |states| {
                states
                    .data_map
                    .get::<CursorImageSurfaceData>()
                    .and_then(|mutex| mutex.lock().ok())
                    .map(|attrs| attrs.hotspot)
                    .unwrap_or_default()
            });
            let cx = (local_x - f64::from(hotspot.x)).round() as i32;
            let cy = (local_y - f64::from(hotspot.y)).round() as i32;
            if rect_intersects_output(cx, cy, 64, 64, vp.logical_w, vp.logical_h) {
                let phys_x = (f64::from(cx) * vp.scale).round() as i32;
                let phys_y = (f64::from(cy) * vp.scale).round() as i32;
                elements.extend(
                    render_elements_from_surface_tree::<
                        GlesRenderer,
                        WaylandSurfaceRenderElement<GlesRenderer>,
                    >(
                        renderer,
                        cursor_surface,
                        (phys_x, phys_y),
                        vp.scale,
                        1.0,
                        Kind::Cursor,
                    )
                    .into_iter()
                    .map(DrmRenderElement::Surface),
                );
            }
        }
        CursorImageStatus::Named(_) => {
            let cx = local_x.round() as i32;
            let cy = local_y.round() as i32;
            if rect_intersects_output(cx, cy, 12, 12, vp.logical_w, vp.logical_h) {
                let phys_x = (local_x * vp.scale).round() as i32;
                let phys_y = (local_y * vp.scale).round() as i32;
                let size = (12.0 * vp.scale).round().max(4.0) as i32;
                let geom = Rectangle::new((phys_x, phys_y).into(), (size, size).into());
                elements.push(DrmRenderElement::Cursor(SolidColorRenderElement::new(
                    cursor_id.clone(),
                    geom,
                    CommitCounter::default(),
                    Color32F::new(0.95, 0.96, 0.98, 1.0),
                    Kind::Cursor,
                )));
            }
        }
    }
}

/// Apply queued `/mnt/sys/display/ctl` DPMS transitions to matching DRM connectors.
fn apply_pending_dpms_changes(gpu: &mut DrmGpuRuntime, state: &mut SmithayCompState) {
    const DRM_MODE_DPMS_ON: u64 = 0;
    const DRM_MODE_DPMS_OFF: u64 = 3;

    for (target, on) in state.pending_dpms_changes.drain(..) {
        let mut updated_connectors = Vec::new();
        for active in gpu.active_crtcs.values_mut() {
            if target == "all" || active.output_name == target {
                let was_off = !active.dpms_on;
                active.dpms_on = on;
                if on && was_off {
                    active.waiting_for_vblank = false;
                }
                updated_connectors.push((active.output_name.clone(), active.connector));
            }
        }
        let dpms_val = if on {
            DRM_MODE_DPMS_ON
        } else {
            DRM_MODE_DPMS_OFF
        };
        let device = gpu.output_manager.device();
        for (output_name, conn_handle) in updated_connectors {
            if let Ok(props) = device.get_properties(conn_handle) {
                for &prop_handle in props.as_props_and_values().0 {
                    if let Ok(info) = device.get_property(prop_handle)
                        && info.name().to_str() == Ok("DPMS")
                    {
                        if let Err(err) = device.set_property(conn_handle, prop_handle, dpms_val) {
                            tracing::warn!(
                                output = %output_name,
                                on,
                                error = %err,
                                "failed to set DRM connector DPMS property"
                            );
                        }
                        break;
                    }
                }
            }
        }
    }
}

/// Apply queued `/mnt/sys/display/ctl` `set-mode` transitions to matching DRM connectors.
///
/// If no matching hardware mode exists or `use_mode` fails, re-syncs the output back to its
/// actual active hardware mode so `/mnt/sys/display` never diverges from the DRM framebuffer.
fn apply_pending_mode_changes(gpu: &mut DrmGpuRuntime, state: &mut SmithayCompState) {
    let pending = std::mem::take(&mut state.pending_mode_changes);
    let empty_elements: DrmOutputRenderElements<GlesRenderer, DrmRenderElement> =
        DrmOutputRenderElements::new();

    for (output_name, req_w, req_h, req_refresh_mhz) in pending {
        let Some(crtc_handle) = gpu
            .active_crtcs
            .iter()
            .find(|(_, active)| active.output_name == output_name)
            .map(|(h, _)| *h)
        else {
            continue;
        };
        let (conn_handle, prev_mode) = match gpu.active_crtcs.get(&crtc_handle) {
            Some(active) => (active.connector, active.active_mode),
            None => continue,
        };

        let matched_hw_mode = gpu
            .output_manager
            .device()
            .get_connector(conn_handle, false)
            .ok()
            .and_then(|info| {
                let target_hz = req_refresh_mhz / 1000;
                info.modes()
                    .iter()
                    .filter(|m| {
                        let (mw, mh) = m.size();
                        u32::from(mw) == req_w && u32::from(mh) == req_h
                    })
                    .min_by_key(|m| m.vrefresh().abs_diff(target_hz))
                    .copied()
            });

        let applied = if let Some(hw_mode) = matched_hw_mode
            && let Some(active) = gpu.active_crtcs.get_mut(&crtc_handle)
        {
            match active
                .drm_output
                .use_mode(hw_mode, &mut gpu.renderer, &empty_elements)
            {
                Ok(()) => {
                    let (mw, mh) = hw_mode.size();
                    let actual_refresh = hw_mode.vrefresh().saturating_mul(1000).max(1);
                    active.active_mode =
                        (u32::from(mw).max(1), u32::from(mh).max(1), actual_refresh);
                    active.waiting_for_vblank = false;
                    Some(active.active_mode)
                }
                Err(err) => {
                    tracing::warn!(
                        output = %output_name,
                        error = %err,
                        "DRM use_mode failed; restoring active mode in /mnt/sys/display"
                    );
                    None
                }
            }
        } else {
            tracing::warn!(
                output = %output_name,
                req_w,
                req_h,
                req_refresh_mhz,
                "no matching DRM connector mode found; restoring active mode in /mnt/sys/display"
            );
            None
        };

        let (final_w, final_h, final_refresh) = applied.unwrap_or(prev_mode);
        let dpms_on = gpu
            .active_crtcs
            .get(&crtc_handle)
            .map(|a| a.dpms_on)
            .unwrap_or(true);
        sync_output_mode_to_state(
            state,
            output_name,
            (final_w, final_h, final_refresh),
            dpms_on,
        );
        state.reflow_output_positions();
    }
}

/// Apply queued `/mnt/sys/display/ctl` brightness changes via `/sys/class/backlight/*`.
///
/// If no writable hardware backlight exists, clears `brightness_percent` back to `None` so
/// `/mnt/sys/display` never reports an unapplied brightness value.
fn apply_pending_brightness_changes(gpu: &DrmGpuRuntime, state: &mut SmithayCompState) {
    let pending = std::mem::take(&mut state.pending_brightness_changes);
    for (output_name, percent) in pending {
        if apply_sysfs_backlight_percent(&output_name, percent) {
            continue;
        }
        tracing::warn!(
            output = %output_name,
            percent,
            "no writable /sys/class/backlight device; clearing reported brightness_percent"
        );
        if let Some(active) = gpu
            .active_crtcs
            .values()
            .find(|a| a.output_name == output_name)
        {
            sync_output_mode_to_state(state, output_name, active.active_mode, active.dpms_on);
        }
    }
}

fn sync_output_mode_to_state(
    state: &mut SmithayCompState,
    output_name: String,
    mode: (u32, u32, u32),
    dpms_on: bool,
) {
    let (logical_x, logical_y, scale) = state
        .outputs
        .get(&output_name)
        .map(|out| {
            let loc = out.current_location();
            (loc.x, loc.y, out.current_scale().fractional_scale() as f32)
        })
        .unwrap_or((0, 0, 1.0));
    state.register_output(OutputConfig {
        name: output_name,
        width: mode.0,
        height: mode.1,
        refresh_mhz: mode.2,
        logical_x,
        logical_y,
        scale,
        enabled: true,
        dpms_on: Some(dpms_on),
        brightness_percent: None,
    });
}
