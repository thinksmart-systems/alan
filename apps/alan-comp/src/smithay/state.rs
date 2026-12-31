//! Shared Smithay Wayland protocol state integrated with [`AlanCompBackend`].
//!
//! Registers the core AlanOS Wayland globals (`wl_compositor`, `wl_shm`, `zwp_linux_dmabuf_v1`,
//! `xdg_wm_base`, `zxdg_decoration_manager_v1`, `zwlr_layer_shell_v1`, `wl_seat`,
//! `wl_data_device_manager`, `ext_data_control_manager_v1`, `ext_idle_notifier_v1`,
//! `zwp_text_input_manager_v3`, `wl_output`) and synchronizes mapped `xdg_toplevel` surfaces,
//! focus, layout geometry, clipboard, display state, and built-in keybindings with
//! [`AlanCompBackend`].

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::io::OwnedFd;
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock};
use std::time::Instant;

use alan_sysfs::{PrivacyShieldMode, WindowRect};
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::input::{ButtonState, KeyState};
use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::input::keyboard::{FilterResult, Keycode, Keysym, ModifiersState, XkbConfig, keysyms};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorImageStatus, MotionEvent, RelativeMotionEvent,
};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode as OutputMode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::{
    ClientData, ClientId, DisconnectReason, ObjectId,
};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DisplayHandle, Resource};
use smithay::utils::{Logical, Point, SERIAL_COUNTER, Serial, Size, Transform};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    CompositorClientState, CompositorHandler, CompositorState, SurfaceAttributes, TraversalAction,
    with_states, with_surface_tree_downward,
};
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier};
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
    clear_data_device_selection, set_data_device_focus, set_data_device_selection,
};
use smithay::wayland::selection::ext_data_control::{DataControlHandler, DataControlState};
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::wayland::shell::wlr_layer::{
    Layer, LayerSurface, WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::wayland::shell::xdg::decoration::{XdgDecorationHandler, XdgDecorationState};
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
    XdgToplevelSurfaceData,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::text_input::TextInputManagerState;
use smithay::{
    delegate_compositor, delegate_data_device, delegate_dmabuf, delegate_ext_data_control,
    delegate_idle_notify, delegate_layer_shell, delegate_output, delegate_seat, delegate_shm,
    delegate_text_input_manager, delegate_xdg_decoration, delegate_xdg_shell,
};
use tokio::runtime::Handle;

use crate::command::{CompositorCommand, CompositorCommandReceiver};
use crate::config::{KeyCombo, KeyModifiers, lookup_builtin_keybinding};
use crate::layout::{OutputConfig, WindowInput};
use crate::state::AlanCompBackend;

/// Fallback compositor client state returned if a Wayland client lacks attached [`ClientState`].
static FALLBACK_CLIENT_STATE: LazyLock<CompositorClientState> =
    LazyLock::new(CompositorClientState::default);

/// Per-client Wayland state attached when inserting an accepted Unix stream.
#[derive(Default)]
pub struct ClientState {
    /// Smithay compositor state for this client.
    pub compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, client_id: ClientId) {
        tracing::debug!(?client_id, "wayland client initialized");
    }

    fn disconnected(&self, client_id: ClientId, reason: DisconnectReason) {
        tracing::debug!(?client_id, ?reason, "wayland client disconnected");
    }
}

/// Core Smithay Wayland protocol state bridging live Wayland clients and [`AlanCompBackend`].
pub struct SmithayCompState {
    /// Shared `/mnt/sys/*` compositor backend.
    pub backend: Arc<AlanCompBackend>,
    /// Tokio runtime handle used for synchronous calls into async [`AlanCompBackend`] methods.
    pub runtime: Handle,
    /// Wayland server display handle.
    pub display_handle: DisplayHandle,
    /// Active Wayland socket name (set as `WAYLAND_DISPLAY` for spawned children).
    pub wayland_socket_name: String,
    /// Compositor start instant for monotonic Wayland frame/input timestamps.
    pub start_time: Instant,

    /// Core `wl_compositor` state.
    pub compositor_state: CompositorState,
    /// `wl_shm` shared-memory buffer state.
    pub shm_state: ShmState,
    /// `zwp_linux_dmabuf_v1` state (global enabled when EGL/DRM renderer is active).
    pub dmabuf_state: DmabufState,
    /// Optional active `dmabuf` global.
    pub dmabuf_global: Option<DmabufGlobal>,
    /// `xdg_wm_base` shell state.
    pub xdg_shell_state: XdgShellState,
    /// `zxdg_decoration_manager_v1` state (server-side decoration default).
    pub xdg_decoration_state: XdgDecorationState,
    /// `zwlr_layer_shell_v1` state hosting AlanOS panels/overlays.
    pub layer_shell_state: WlrLayerShellState,
    /// `wl_seat` registry.
    pub seat_state: SeatState<Self>,
    /// Primary compositor seat.
    pub seat: Seat<Self>,
    /// `wl_data_device_manager` clipboard/DnD state.
    pub data_device_state: DataDeviceState,
    /// `ext_data_control_manager_v1` privileged clipboard state.
    pub data_control_state: DataControlState,
    /// `ext_idle_notifier_v1` idle notification state wired to real physical input.
    pub idle_notifier_state: IdleNotifierState<Self>,
    /// `zwp_text_input_manager_v3` IME surface focus/commit plumbing.
    pub text_input_state: TextInputManagerState,
    /// `wl_output` manager state.
    pub output_manager_state: OutputManagerState,

    /// Registered Smithay outputs keyed by connector name (`HEADLESS-1`, `WINIT-1`, `eDP-1`, ...).
    pub outputs: HashMap<String, Output>,
    /// Mapped `xdg_toplevel` surfaces keyed by `/mnt/sys/win/windows/<id>` identifier.
    pub mapped_toplevels: HashMap<String, ToplevelSurface>,
    /// Reverse lookup from `wl_surface` object ID to `/mnt/sys/win` window ID.
    pub surface_to_window: HashMap<ObjectId, String>,
    /// Tracked `wlr-layer-shell-v1` surfaces.
    pub layer_surfaces: Vec<LayerSurface>,
    /// Last configured `(width, height, activated)` per window ID to avoid redundant configures.
    last_configured: HashMap<String, (u32, u32, bool)>,
    /// Last observed `/mnt/sys/win` generation counter.
    last_win_gen: u64,
    /// Monotonic window ID counter (`w-1`, `w-2`, ...).
    next_window_serial: u64,
    /// Current pointer location in logical coordinates.
    pub pointer_location: Point<f64, Logical>,
    /// Server-side clipboard UTF-8 text set via `/mnt/sys/clipboard/ctl`.
    clipboard_text: Option<String>,
    /// Pending VT switch target requested by `Ctrl+Alt+F1..F12` (consumed by DRM backend).
    pub pending_vt_switch: Option<i32>,
}

impl SmithayCompState {
    /// Construct a new [`SmithayCompState`] registering all AlanOS Wayland globals.
    pub fn new(
        display_handle: DisplayHandle,
        loop_handle: LoopHandle<'static, Self>,
        backend: Arc<AlanCompBackend>,
        runtime: Handle,
        wayland_socket_name: String,
        seat_name: &str,
        repeat_delay_ms: u32,
        repeat_rate: u32,
    ) -> Self {
        let compositor_state = CompositorState::new::<Self>(&display_handle);
        let shm_state = ShmState::new::<Self>(&display_handle, Vec::new());
        let dmabuf_state = DmabufState::new();
        let xdg_shell_state = XdgShellState::new::<Self>(&display_handle);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(&display_handle);
        let layer_shell_state = WlrLayerShellState::new::<Self>(&display_handle);
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&display_handle, seat_name);
        if let Err(err) = seat.add_keyboard(
            XkbConfig::default(),
            repeat_delay_ms.min(i32::MAX as u32) as i32,
            repeat_rate.min(i32::MAX as u32) as i32,
        ) {
            tracing::warn!(error = %err, "failed to initialize xkb keyboard on Wayland seat");
        }
        let _pointer = seat.add_pointer();
        let data_device_state = DataDeviceState::new::<Self>(&display_handle);
        let data_control_state = DataControlState::new::<Self, _>(&display_handle, None, |_| true);
        let idle_notifier_state = IdleNotifierState::new(&display_handle, loop_handle);
        let text_input_state = TextInputManagerState::new::<Self>(&display_handle);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&display_handle);

        Self {
            backend,
            runtime,
            display_handle,
            wayland_socket_name,
            start_time: Instant::now(),
            compositor_state,
            shm_state,
            dmabuf_state,
            dmabuf_global: None,
            xdg_shell_state,
            xdg_decoration_state,
            layer_shell_state,
            seat_state,
            seat,
            data_device_state,
            data_control_state,
            idle_notifier_state,
            text_input_state,
            output_manager_state,
            outputs: HashMap::new(),
            mapped_toplevels: HashMap::new(),
            surface_to_window: HashMap::new(),
            layer_surfaces: Vec::new(),
            last_configured: HashMap::new(),
            last_win_gen: 0,
            next_window_serial: 1,
            pointer_location: (0.0, 0.0).into(),
            clipboard_text: None,
            pending_vt_switch: None,
        }
    }

    /// Elapsed compositor uptime in milliseconds (wrapping `u32` per Wayland protocol).
    pub fn elapsed_ms(&self) -> u32 {
        self.start_time.elapsed().as_millis() as u32
    }

    /// Register or update a Smithay [`Output`] and mirror its geometry into [`AlanCompBackend`].
    pub fn register_output(&mut self, cfg: OutputConfig) {
        let mode = OutputMode {
            size: (cfg.width as i32, cfg.height as i32).into(),
            refresh: cfg.refresh_mhz as i32,
        };
        let scale = Scale::Fractional(f64::from(cfg.scale));
        let location = (cfg.logical_x, cfg.logical_y).into();

        if let Some(existing) = self.outputs.get(&cfg.name) {
            existing.change_current_state(
                Some(mode),
                Some(Transform::Normal),
                Some(scale),
                Some(location),
            );
        } else {
            let output = Output::new(
                cfg.name.clone(),
                PhysicalProperties {
                    size: (0, 0).into(),
                    subpixel: Subpixel::Unknown,
                    make: "AlanOS".to_string(),
                    model: cfg.name.clone(),
                },
            );
            output.change_current_state(
                Some(mode),
                Some(Transform::Normal),
                Some(scale),
                Some(location),
            );
            output.set_preferred(mode);
            let _global = output.create_global::<Self>(&self.display_handle);
            self.outputs.insert(cfg.name.clone(), output);
        }

        if let Err(code) = self.runtime.block_on(self.backend.register_output(cfg)) {
            tracing::warn!(%code, "failed to mirror output registration into AlanCompBackend");
        }
    }

    /// Remove an output from both Smithay and [`AlanCompBackend`].
    pub fn remove_output(&mut self, name: &str) {
        self.outputs.remove(name);
        if let Err(code) = self.runtime.block_on(self.backend.remove_output(name)) {
            tracing::warn!(output = name, %code, "failed to remove output from AlanCompBackend");
        }
    }

    /// Drain all pending [`CompositorCommand`] items and apply them to live Wayland surfaces.
    pub fn drain_commands(&mut self, cmd_rx: &mut CompositorCommandReceiver) {
        while let Ok(cmd) = cmd_rx.try_recv() {
            self.apply_command(cmd);
        }
    }

    fn apply_command(&mut self, cmd: CompositorCommand) {
        match cmd {
            CompositorCommand::FocusWindow { window_id } => {
                self.apply_focus_window(&window_id);
            }
            CompositorCommand::CloseWindow { window_id } => {
                if let Some(toplevel) = self.mapped_toplevels.get(&window_id) {
                    toplevel.send_close();
                }
            }
            CompositorCommand::EmergencyRevokeAll => {
                let serial = SERIAL_COUNTER.next_serial();
                let time = self.elapsed_ms();
                if let Some(pointer) = self.seat.get_pointer() {
                    pointer.unset_grab(self, serial, time);
                }
                if let Some(keyboard) = self.seat.get_keyboard() {
                    keyboard.unset_grab(self);
                }
                tracing::info!("applied EmergencyRevokeAll to Smithay seat grabs");
            }
            CompositorCommand::Dpms { output, on } => {
                tracing::debug!(output, on, "recorded DPMS command");
            }
            CompositorCommand::SetScale { output, scale } => {
                if let Some(out) = self.outputs.get(&output) {
                    out.change_current_state(
                        None,
                        None,
                        Some(Scale::Fractional(f64::from(scale))),
                        None,
                    );
                }
                self.sync_layout_to_wayland();
            }
            CompositorCommand::SetMode {
                output,
                width,
                height,
                refresh_mhz,
                ..
            } => {
                if let Some(out) = self.outputs.get(&output) {
                    let mode = OutputMode {
                        size: (width as i32, height as i32).into(),
                        refresh: refresh_mhz as i32,
                    };
                    out.change_current_state(Some(mode), None, None, None);
                }
                self.sync_layout_to_wayland();
            }
            CompositorCommand::SetBrightness { output, percent } => {
                tracing::debug!(output, percent, "recorded brightness command");
            }
            CompositorCommand::ClipboardClear => {
                self.clipboard_text = None;
                clear_data_device_selection(&self.display_handle, &self.seat);
            }
            CompositorCommand::ClipboardSetText { text } => {
                self.clipboard_text = Some(text);
                set_data_device_selection(
                    &self.display_handle,
                    &self.seat,
                    vec![
                        "text/plain;charset=utf-8".to_string(),
                        "text/plain".to_string(),
                    ],
                    (),
                );
            }
            CompositorCommand::SpawnTerminal { argv } => {
                self.spawn_argv(&argv);
            }
        }
    }

    fn apply_focus_window(&mut self, window_id: &str) {
        let target_surface = self
            .mapped_toplevels
            .get(window_id)
            .map(|tl| tl.wl_surface().clone());
        let serial = SERIAL_COUNTER.next_serial();
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, target_surface.clone(), serial);
        }
        let target_client = target_surface
            .as_ref()
            .and_then(|surf| self.display_handle.get_client(surf.id()).ok());
        set_data_device_focus(&self.display_handle, &self.seat, target_client);

        for (id, toplevel) in &self.mapped_toplevels {
            let active = id == window_id;
            toplevel.with_pending_state(|st| {
                if active {
                    st.states.set(xdg_toplevel::State::Activated);
                } else {
                    st.states.unset(xdg_toplevel::State::Activated);
                }
            });
            toplevel.send_configure();
        }
    }

    fn spawn_argv(&self, argv: &[String]) {
        let Some((program, args)) = argv.split_first() else {
            return;
        };
        let mut cmd = Command::new(program);
        cmd.args(args)
            .env("WAYLAND_DISPLAY", &self.wayland_socket_name)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match cmd.spawn() {
            Ok(child) => {
                tracing::info!(
                    program,
                    pid = child.id(),
                    "spawned compositor child process"
                );
            }
            Err(err) => {
                tracing::warn!(program, error = %err, "failed to spawn compositor child process");
            }
        }
    }

    /// Reconcile [`AlanCompBackend`] layout rectangles and focus state into live `xdg_toplevel`
    /// configure events whenever `/mnt/sys/win` generation advances.
    pub fn sync_layout_to_wayland(&mut self) {
        // Also prune any dead surfaces whose Wayland client disconnected abruptly.
        let dead_ids: Vec<String> = self
            .mapped_toplevels
            .iter()
            .filter(|(_, tl)| !tl.alive())
            .map(|(id, _)| id.clone())
            .collect();
        for id in dead_ids {
            self.unmap_window_id(&id);
        }

        let current_gen = self.runtime.block_on(self.backend.win_generation());
        if current_gen == self.last_win_gen {
            return;
        }
        self.last_win_gen = current_gen;

        let geometries = self.runtime.block_on(self.backend.window_geometries());
        for (window_id, rect, focused) in geometries {
            let desired = (rect.width, rect.height, focused);
            if self.last_configured.get(&window_id) == Some(&desired) {
                continue;
            }
            if let Some(toplevel) = self.mapped_toplevels.get(&window_id) {
                toplevel.with_pending_state(|st| {
                    st.size = Some(Size::from((rect.width as i32, rect.height as i32)));
                    if focused {
                        st.states.set(xdg_toplevel::State::Activated);
                    } else {
                        st.states.unset(xdg_toplevel::State::Activated);
                    }
                });
                toplevel.send_configure();
                self.last_configured.insert(window_id, desired);
            }
        }
    }

    /// Process a physical keyboard event: update idle state, check VT switch + built-in AlanOS
    /// keybindings, and forward unhandled keys to the focused Wayland client.
    pub fn handle_keyboard_input(&mut self, keycode: Keycode, state: KeyState, time: u32) {
        self.record_physical_activity();
        let serial = SERIAL_COUNTER.next_serial();
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };

        let mut matched_action = None;
        let mut matched_vt = None;
        let _ = keyboard.input::<(), _>(
            self,
            keycode,
            state,
            serial,
            time,
            |_comp, modifiers, keysym_handle| {
                if state != KeyState::Pressed {
                    return FilterResult::Forward;
                }
                let sym = keysym_handle.modified_sym();
                if let Some(vt) = vt_switch_target(modifiers, sym) {
                    matched_vt = Some(vt);
                    return FilterResult::Intercept(());
                }
                if let Some(combo) = key_combo_from_smithay(modifiers, sym)
                    && let Some(action) = lookup_builtin_keybinding(combo.modifiers, combo.key)
                {
                    matched_action = Some(action);
                    return FilterResult::Intercept(());
                }
                FilterResult::Forward
            },
        );

        if let Some(vt) = matched_vt {
            self.pending_vt_switch = Some(vt);
        }
        if let Some(action) = matched_action {
            if let Err(code) = self
                .runtime
                .block_on(self.backend.handle_key_action(action))
            {
                tracing::warn!(?action, %code, "built-in keybinding action failed");
            }
        }
    }

    /// Process an absolute pointer motion event in logical coordinates.
    pub fn handle_pointer_motion_absolute(&mut self, location: Point<f64, Logical>, time: u32) {
        self.record_physical_activity();
        self.pointer_location = location;
        let serial = SERIAL_COUNTER.next_serial();
        let under = self.surface_under_pointer(location);
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.motion(
                self,
                under,
                &MotionEvent {
                    location,
                    serial,
                    time,
                },
            );
            pointer.frame(self);
        }
    }

    /// Process a relative pointer motion delta (used by `libinput` on DRM).
    pub fn handle_pointer_motion_relative(
        &mut self,
        delta: Point<f64, Logical>,
        delta_unaccel: Point<f64, Logical>,
        utime: u64,
        time: u32,
    ) {
        self.record_physical_activity();
        self.pointer_location += delta;
        self.pointer_location.x = self.pointer_location.x.max(0.0);
        self.pointer_location.y = self.pointer_location.y.max(0.0);
        let serial = SERIAL_COUNTER.next_serial();
        let under = self.surface_under_pointer(self.pointer_location);
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.motion(
                self,
                under.clone(),
                &MotionEvent {
                    location: self.pointer_location,
                    serial,
                    time,
                },
            );
            pointer.relative_motion(
                self,
                under,
                &RelativeMotionEvent {
                    delta,
                    delta_unaccel,
                    utime,
                },
            );
            pointer.frame(self);
        }
    }

    /// Process a pointer button event.
    pub fn handle_pointer_button(&mut self, button: u32, state: ButtonState, time: u32) {
        self.record_physical_activity();
        let serial = SERIAL_COUNTER.next_serial();
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.button(
                self,
                &ButtonEvent {
                    serial,
                    time,
                    button,
                    state,
                },
            );
            pointer.frame(self);
        }
    }

    /// Process a pointer scroll axis frame.
    pub fn handle_pointer_axis(&mut self, frame: AxisFrame) {
        self.record_physical_activity();
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.axis(self, frame);
            pointer.frame(self);
        }
    }

    /// Notify both `ext-idle-notify-v1` and `/mnt/sys/input` of real physical input.
    pub fn record_physical_activity(&mut self) {
        self.idle_notifier_state.notify_activity(&self.seat);
        self.runtime.block_on(self.backend.record_physical_input());
    }

    /// Send Wayland frame-done callbacks to all mapped toplevel and layer surfaces.
    pub fn send_frame_callbacks(&self) {
        let time = self.elapsed_ms();
        for toplevel in self.mapped_toplevels.values() {
            send_frames_surface_tree(toplevel.wl_surface(), time);
        }
        for layer in &self.layer_surfaces {
            send_frames_surface_tree(layer.wl_surface(), time);
        }
    }

    /// Return mapped `(WlSurface, WindowRect)` pairs for rendering.
    pub fn mapped_render_targets(&self) -> Vec<(WlSurface, WindowRect)> {
        let geometries = self.runtime.block_on(self.backend.window_geometries());
        let mut out = Vec::with_capacity(geometries.len());
        for (id, rect, _) in geometries {
            if let Some(toplevel) = self.mapped_toplevels.get(&id) {
                out.push((toplevel.wl_surface().clone(), rect));
            }
        }
        out
    }

    fn surface_under_pointer(
        &self,
        location: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        for (surface, rect) in self.mapped_render_targets() {
            let x = f64::from(rect.x);
            let y = f64::from(rect.y);
            let w = f64::from(rect.width);
            let h = f64::from(rect.height);
            if location.x >= x && location.x < x + w && location.y >= y && location.y < y + h {
                return Some((surface, (x, y).into()));
            }
        }
        None
    }

    fn register_or_update_toplevel_on_commit(&mut self, surface: &WlSurface) {
        let Some(toplevel) = self
            .xdg_shell_state
            .toplevel_surfaces()
            .iter()
            .find(|tl| tl.wl_surface() == surface)
            .cloned()
        else {
            return;
        };

        let (app_id, title) = read_toplevel_identity(surface);
        let obj_id = surface.id();

        if let Some(window_id) = self.surface_to_window.get(&obj_id).cloned() {
            if let Err(code) = self.runtime.block_on(
                self.backend
                    .update_window_identity(&window_id, app_id, title),
            ) {
                tracing::debug!(window_id, %code, "failed to update window identity on commit");
            }
            return;
        }

        // Register newly committed toplevel in AlanCompBackend and send exact layout rect.
        let window_id = format!("w-{}", self.next_window_serial);
        self.next_window_serial = self.next_window_serial.saturating_add(1);

        let pid = self
            .display_handle
            .get_client(obj_id.clone())
            .ok()
            .and_then(|client| client.get_credentials(&self.display_handle).ok())
            .and_then(|cred| u32::try_from(cred.pid).ok());

        let input = WindowInput {
            id: window_id.clone(),
            app_id: app_id.unwrap_or_default(),
            title: title.unwrap_or_default(),
            pid,
            cgroup: None,
            alan_process: None,
            output: None,
            width_ratio: None,
            privacy_shield: PrivacyShieldMode::Normal,
        };

        match self.runtime.block_on(self.backend.add_window(input)) {
            Ok(meta) => {
                let rect = meta.rect;
                self.surface_to_window.insert(obj_id, window_id.clone());
                self.mapped_toplevels
                    .insert(window_id.clone(), toplevel.clone());
                toplevel.with_pending_state(|st| {
                    st.size = Some(Size::from((rect.width as i32, rect.height as i32)));
                    st.states.set(xdg_toplevel::State::Activated);
                });
                toplevel.send_configure();
                self.last_configured
                    .insert(window_id.clone(), (rect.width, rect.height, true));
                self.apply_focus_window(&window_id);
                self.last_win_gen = self.runtime.block_on(self.backend.win_generation());
            }
            Err(code) => {
                tracing::warn!(window_id, %code, "failed to register Wayland toplevel in AlanCompBackend");
            }
        }
    }

    fn unmap_window_id(&mut self, window_id: &str) {
        if let Some(toplevel) = self.mapped_toplevels.remove(window_id) {
            self.surface_to_window.remove(&toplevel.wl_surface().id());
        }
        self.last_configured.remove(window_id);
        if let Err(code) = self.runtime.block_on(self.backend.remove_window(window_id)) {
            tracing::debug!(window_id, %code, "window already removed from AlanCompBackend");
        }
        self.last_win_gen = self.runtime.block_on(self.backend.win_generation());
    }
}

fn read_toplevel_identity(surface: &WlSurface) -> (Option<String>, Option<String>) {
    with_states(surface, |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|mutex| mutex.lock().ok())
            .map(|data| (data.app_id.clone(), data.title.clone()))
            .unwrap_or((None, None))
    })
}

fn send_frames_surface_tree(surface: &WlSurface, time: u32) {
    with_surface_tree_downward(
        surface,
        (),
        |_, _, &()| TraversalAction::DoChildren(()),
        |_surf, states, &()| {
            for callback in states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .frame_callbacks
                .drain(..)
            {
                callback.done(time);
            }
        },
        |_, _, &()| true,
    );
}

fn vt_switch_target(modifiers: &ModifiersState, sym: Keysym) -> Option<i32> {
    let raw = sym.raw();
    if (0x1008_fe01..=0x1008_fe0c).contains(&raw) {
        return Some((raw - 0x1008_fe00) as i32);
    }
    if modifiers.ctrl && modifiers.alt && (0xffbe..=0xffc9).contains(&raw) {
        return Some((raw - 0xffbd) as i32);
    }
    None
}

fn key_combo_from_smithay(modifiers: &ModifiersState, sym: Keysym) -> Option<KeyCombo> {
    let key: &'static str = match sym.raw() {
        keysyms::KEY_Return => "Return",
        keysyms::KEY_Escape => "Escape",
        keysyms::KEY_q | keysyms::KEY_Q => "Q",
        keysyms::KEY_h | keysyms::KEY_H => "H",
        keysyms::KEY_l | keysyms::KEY_L => "L",
        keysyms::KEY_f | keysyms::KEY_F => "F",
        _ => return None,
    };
    Some(KeyCombo {
        modifiers: KeyModifiers {
            super_key: modifiers.logo,
            shift: modifiers.shift,
            ctrl: modifiers.ctrl,
            alt: modifiers.alt,
        },
        key,
    })
}

impl BufferHandler for SmithayCompState {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl CompositorHandler for SmithayCompState {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        client
            .get_data::<ClientState>()
            .map(|data| &data.compositor_state)
            .unwrap_or(&FALLBACK_CLIENT_STATE)
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        self.register_or_update_toplevel_on_commit(surface);
    }
}

impl ShmHandler for SmithayCompState {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl DmabufHandler for SmithayCompState {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        _dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        let _ = notifier.successful::<Self>();
    }
}

impl XdgShellHandler for SmithayCompState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        surface.with_pending_state(|st| {
            st.states.set(xdg_toplevel::State::Activated);
        });
        surface.send_configure();
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        let _ = surface.send_configure();
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: WlSeat, _serial: Serial) {}

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|st| {
            st.geometry = positioner.get_geometry();
            st.positioner = positioner;
        });
        surface.send_repositioned(token);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let obj_id = surface.wl_surface().id();
        if let Some(window_id) = self.surface_to_window.remove(&obj_id) {
            self.unmap_window_id(&window_id);
        }
    }
}

impl XdgDecorationHandler for SmithayCompState {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|st| {
            st.decoration_mode = Some(zxdg_toplevel_decoration_v1::Mode::ServerSide);
        });
        toplevel.send_configure();
    }

    fn request_mode(
        &mut self,
        toplevel: ToplevelSurface,
        _mode: zxdg_toplevel_decoration_v1::Mode,
    ) {
        toplevel.with_pending_state(|st| {
            st.decoration_mode = Some(zxdg_toplevel_decoration_v1::Mode::ServerSide);
        });
        toplevel.send_configure();
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|st| {
            st.decoration_mode = Some(zxdg_toplevel_decoration_v1::Mode::ServerSide);
        });
        toplevel.send_configure();
    }
}

impl WlrLayerShellHandler for SmithayCompState {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: LayerSurface,
        _output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        tracing::debug!(namespace, "registered wlr-layer-shell surface");
        surface.send_configure();
        self.layer_surfaces.push(surface);
    }

    fn layer_destroyed(&mut self, surface: LayerSurface) {
        self.layer_surfaces
            .retain(|existing| existing.wl_surface() != surface.wl_surface());
    }
}

impl SeatHandler for SmithayCompState {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let client = focused.and_then(|surf| self.display_handle.get_client(surf.id()).ok());
        set_data_device_focus(&self.display_handle, seat, client);
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, _image: CursorImageStatus) {}
}

impl SelectionHandler for SmithayCompState {
    type SelectionUserData = ();

    fn new_selection(
        &mut self,
        _ty: SelectionTarget,
        _source: Option<SelectionSource>,
        _seat: Seat<Self>,
    ) {
    }

    fn send_selection(
        &mut self,
        ty: SelectionTarget,
        _mime_type: String,
        fd: OwnedFd,
        _seat: Seat<Self>,
        _user_data: &Self::SelectionUserData,
    ) {
        if ty == SelectionTarget::Clipboard
            && let Some(text) = &self.clipboard_text
        {
            let mut file = std::fs::File::from(fd);
            let _ = file.write_all(text.as_bytes());
        }
    }
}

impl DataDeviceHandler for SmithayCompState {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for SmithayCompState {}
impl ServerDndGrabHandler for SmithayCompState {}

impl DataControlHandler for SmithayCompState {
    fn data_control_state(&self) -> &DataControlState {
        &self.data_control_state
    }
}

impl IdleNotifierHandler for SmithayCompState {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notifier_state
    }
}

impl OutputHandler for SmithayCompState {}

delegate_compositor!(SmithayCompState);
delegate_shm!(SmithayCompState);
delegate_dmabuf!(SmithayCompState);
delegate_xdg_shell!(SmithayCompState);
delegate_xdg_decoration!(SmithayCompState);
delegate_layer_shell!(SmithayCompState);
delegate_seat!(SmithayCompState);
delegate_data_device!(SmithayCompState);
delegate_ext_data_control!(SmithayCompState);
delegate_idle_notify!(SmithayCompState);
delegate_text_input_manager!(SmithayCompState);
delegate_output!(SmithayCompState);
