//! Shared Smithay Wayland protocol state integrated with [`AlanCompBackend`].
//!
//! Registers the core AlanOS Wayland globals (`wl_compositor`, `wl_shm`, `zwp_linux_dmabuf_v1`,
//! `xdg_wm_base`, `zxdg_decoration_manager_v1`, `zwlr_layer_shell_v1`, `wl_seat`,
//! `wl_data_device_manager`, `ext_data_control_manager_v1`, `ext_idle_notifier_v1`,
//! `zwp_text_input_manager_v3`, `wl_output`) and synchronizes mapped `xdg_toplevel` surfaces,
//! `xdg_popup` menus, focus, layout geometry, clipboard, display state, and built-in keybindings
//! with [`AlanCompBackend`].

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

use alan_sysfs::{PrivacyShieldMode, SysCompositorBackend, WindowRect};
use smithay::backend::input::KeyState;
use smithay::desktop::PopupManager;
use smithay::input::keyboard::{FilterResult, Keycode, XkbConfig};
use smithay::input::pointer::CursorImageStatus;
use smithay::input::{Seat, SeatState};
use smithay::output::{Mode as OutputMode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::{
    ClientData, ClientId, DisconnectReason, GlobalId, ObjectId,
};
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource};
use smithay::utils::{Logical, Point, SERIAL_COUNTER, Size, Transform};
use smithay::wayland::compositor::{CompositorClientState, CompositorState, with_states};
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufState};
use smithay::wayland::idle_notify::IdleNotifierState;
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::selection::data_device::{
    DataDeviceState, clear_data_device_selection, set_data_device_focus, set_data_device_selection,
};
use smithay::wayland::selection::ext_data_control::DataControlState;
use smithay::wayland::shell::wlr_layer::{
    Anchor, ExclusiveZone, KeyboardInteractivity, Layer, LayerSurface, LayerSurfaceCachedState,
    WlrLayerShellState,
};
use smithay::wayland::shell::xdg::decoration::XdgDecorationState;
use smithay::wayland::shell::xdg::{ToplevelSurface, XdgShellState};
use smithay::wayland::shm::ShmState;
use smithay::wayland::text_input::TextInputManagerState;
use tokio::runtime::Handle;

use crate::command::{CompositorCommand, CompositorCommandReceiver};
use crate::config::{InputConfig, lookup_builtin_keybinding};
use crate::layout::{OutputConfig, WindowInput};
use crate::smithay::helpers::{
    clamp_point_to_output_rects, hit_test_surface_tree, key_combo_from_smithay,
    read_toplevel_identity, resolve_layer_axis, send_frames_surface_tree, surface_has_buffer,
    vt_switch_target,
};
use crate::state::AlanCompBackend;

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

/// Tracked `wlr-layer-shell-v1` surface paired with its assigned compositor [`Layer`] and output.
#[derive(Debug, Clone)]
pub struct TrackedLayerSurface {
    /// Underlying Smithay layer surface handle.
    pub surface: LayerSurface,
    /// Protocol layer (`Background`, `Bottom`, `Top`, `Overlay`).
    pub layer: Layer,
    /// Optional target `wl_output` requested by the client (`None` defaults to primary output).
    pub output: Option<WlOutput>,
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
    /// Tracked `xdg_popup` manager for menus/tooltips/popovers.
    pub popups: PopupManager,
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
    /// Wayland `wl_output` registry global IDs keyed by connector name (removed on disconnect).
    output_globals: HashMap<String, GlobalId>,
    /// Mapped `xdg_toplevel` surfaces keyed by `/mnt/sys/win/windows/<id>` identifier.
    pub mapped_toplevels: HashMap<String, ToplevelSurface>,
    /// Reverse lookup from `wl_surface` object ID to `/mnt/sys/win` window ID.
    pub surface_to_window: HashMap<ObjectId, String>,
    /// Tracked `wlr-layer-shell-v1` surfaces with their assigned layer ordering.
    pub layer_surfaces: Vec<TrackedLayerSurface>,
    /// Last configured `(width, height, activated)` per window ID to avoid redundant configures.
    last_configured: HashMap<String, (u32, u32, bool)>,
    /// Last observed `/mnt/sys/win` generation counter.
    last_win_gen: u64,
    /// Monotonic window ID counter (`w-1`, `w-2`, ...).
    next_window_serial: u64,
    /// Current pointer location in logical coordinates.
    pub pointer_location: Point<f64, Logical>,
    /// Current pointer cursor image posture requested by clients.
    pub cursor_status: CursorImageStatus,
    /// Tracked `wlr-layer-shell-v1` surface holding `Exclusive` or `OnDemand` keyboard focus.
    pub(crate) focused_layer_surface: Option<WlSurface>,
    /// Spawned child processes (e.g. `Super+Return` terminals) reaped via `try_wait`.
    spawned_children: Vec<Child>,
    /// Server-side clipboard UTF-8 text set via `/mnt/sys/clipboard/ctl`.
    clipboard_text: Option<String>,
    /// Pending deferred `(expected_gen, mime)` client clipboard read drained after `new_selection`.
    pub(crate) pending_clipboard_read: Option<(u64, String)>,
    /// Monotonic clipboard selection generation guarding async client clipboard reads.
    pub clipboard_selection_gen: Arc<tokio::sync::Mutex<u64>>,
    /// Bounded concurrency permit pool for off-thread clipboard pipe reads and writes.
    pub clipboard_io_permits: Arc<tokio::sync::Semaphore>,
    /// Pending VT switch target requested by `Ctrl+Alt+F1..F12` (consumed by DRM backend).
    pub pending_vt_switch: Option<i32>,
    /// Pending `(output_or_all, dpms_on)` transitions queued from `/mnt/sys/display/ctl`.
    pub pending_dpms_changes: Vec<(String, bool)>,
    /// Pending `(output_name, width, height, refresh_mhz)` mode changes queued from `/mnt/sys/display/ctl`.
    pub pending_mode_changes: Vec<(String, u32, u32, u32)>,
    /// Pending `(output_name, percent)` brightness updates queued from `/mnt/sys/display/ctl`.
    pub pending_brightness_changes: Vec<(String, u8)>,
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
        input: &InputConfig,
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
            input.repeat_delay_ms.min(i32::MAX as u32) as i32,
            input.repeat_rate.min(i32::MAX as u32) as i32,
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
            popups: PopupManager::default(),
            seat_state,
            seat,
            data_device_state,
            data_control_state,
            idle_notifier_state,
            text_input_state,
            output_manager_state,
            outputs: HashMap::new(),
            output_globals: HashMap::new(),
            mapped_toplevels: HashMap::new(),
            surface_to_window: HashMap::new(),
            layer_surfaces: Vec::new(),
            last_configured: HashMap::new(),
            last_win_gen: 0,
            next_window_serial: 1,
            pointer_location: (0.0, 0.0).into(),
            cursor_status: CursorImageStatus::default_named(),
            focused_layer_surface: None,
            spawned_children: Vec::new(),
            clipboard_text: None,
            pending_clipboard_read: None,
            clipboard_selection_gen: Arc::new(tokio::sync::Mutex::new(0)),
            clipboard_io_permits: Arc::new(tokio::sync::Semaphore::new(16)),
            pending_vt_switch: None,
            pending_dpms_changes: Vec::new(),
            pending_mode_changes: Vec::new(),
            pending_brightness_changes: Vec::new(),
        }
    }

    /// Return the current server-set clipboard UTF-8 text, if any.
    pub(crate) fn clipboard_text(&self) -> Option<&str> {
        self.clipboard_text.as_deref()
    }

    /// Atomically increment and return the clipboard selection generation counter.
    pub(crate) fn bump_clipboard_selection_gen(&self) -> u64 {
        self.runtime.block_on(async {
            let mut gen_guard = self.clipboard_selection_gen.lock().await;
            *gen_guard = gen_guard.saturating_add(1);
            *gen_guard
        })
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
            let global = output.create_global::<Self>(&self.display_handle);
            self.output_globals.insert(cfg.name.clone(), global);
            self.outputs.insert(cfg.name.clone(), output);
        }

        if let Err(code) = self.runtime.block_on(self.backend.register_output(cfg)) {
            tracing::warn!(%code, "failed to mirror output registration into AlanCompBackend");
        }
        self.reconfigure_all_layer_surfaces();
        self.sync_surface_outputs();
        self.refresh_pointer_focus();
    }

    /// Remove an output from both Smithay and [`AlanCompBackend`], clamping the pointer into
    /// remaining connected outputs and notifying surfaces that left the disconnected output.
    pub fn remove_output(&mut self, name: &str) {
        if let Some(removed) = self.outputs.remove(name) {
            self.leave_output_for_all_surfaces(&removed);
        }
        if let Some(global_id) = self.output_globals.remove(name) {
            self.display_handle.remove_global::<Self>(global_id);
        }
        self.pointer_location = self.clamp_pointer_to_outputs(self.pointer_location);
        if let Err(code) = self.runtime.block_on(self.backend.remove_output(name)) {
            tracing::warn!(output = name, %code, "failed to remove output from AlanCompBackend");
        }
        self.sync_layer_exclusive_zones();
        self.reconfigure_all_layer_surfaces();
        self.sync_surface_outputs();
        self.refresh_pointer_focus();
    }

    /// Drain all pending [`CompositorCommand`] items and apply them to live Wayland surfaces.
    pub fn drain_commands(&mut self, cmd_rx: &mut CompositorCommandReceiver) {
        self.reap_spawned_children();
        self.drain_pending_clipboard_read();
        while let Ok(cmd) = cmd_rx.try_recv() {
            self.apply_command(cmd);
        }
    }

    /// Reap any exited child processes spawned by compositor keybindings.
    pub fn reap_spawned_children(&mut self) {
        self.spawned_children
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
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
                tracing::debug!(output, on, "queued DPMS command");
                self.pending_dpms_changes.push((output, on));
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
                self.reconfigure_all_layer_surfaces();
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
                self.pending_mode_changes
                    .push((output, width, height, refresh_mhz));
                self.sync_layout_to_wayland();
                self.reconfigure_all_layer_surfaces();
            }
            CompositorCommand::SetBrightness { output, percent } => {
                tracing::debug!(output, percent, "queued brightness command");
                self.pending_brightness_changes.push((output, percent));
            }
            CompositorCommand::ClipboardClear => {
                let _ = self.bump_clipboard_selection_gen();
                self.pending_clipboard_read = None;
                self.clipboard_text = None;
                clear_data_device_selection(&self.display_handle, &self.seat);
            }
            CompositorCommand::ClipboardSetText { text } => {
                let _ = self.bump_clipboard_selection_gen();
                self.pending_clipboard_read = None;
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

    pub(crate) fn apply_focus_window(&mut self, window_id: &str) {
        if let Some(exclusive_surf) = self.top_exclusive_layer_surface() {
            self.focused_layer_surface = Some(exclusive_surf.clone());
            self.set_seat_focus(Some(exclusive_surf));
        } else {
            self.focused_layer_surface = None;
            let target_surface = self
                .mapped_toplevels
                .get(window_id)
                .map(|tl| tl.wl_surface().clone());
            self.set_seat_focus(target_surface);
        }
        self.sync_toplevel_activated_state(window_id);
    }

    fn sync_toplevel_activated_state(&self, focused_window_id: &str) {
        for (id, toplevel) in &self.mapped_toplevels {
            let active = id == focused_window_id;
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

    pub(crate) fn set_seat_focus(&mut self, target_surface: Option<WlSurface>) {
        let serial = SERIAL_COUNTER.next_serial();
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, target_surface.clone(), serial);
        }
        let target_client = target_surface
            .as_ref()
            .and_then(|surf| self.display_handle.get_client(surf.id()).ok());
        set_data_device_focus(&self.display_handle, &self.seat, target_client);
    }

    fn spawn_argv(&mut self, argv: &[String]) {
        self.reap_spawned_children();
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
                self.spawned_children.push(child);
            }
            Err(err) => {
                tracing::warn!(program, error = %err, "failed to spawn compositor child process");
            }
        }
    }

    /// Reconcile [`AlanCompBackend`] layout rectangles and focus state into live `xdg_toplevel`
    /// configure events whenever `/mnt/sys/win` generation advances.
    pub fn sync_layout_to_wayland(&mut self) {
        let dead_ids: Vec<String> = self
            .mapped_toplevels
            .iter()
            .filter(|(_, tl)| !tl.alive())
            .map(|(id, _)| id.clone())
            .collect();
        for id in dead_ids {
            self.unmap_window_id(&id);
        }
        self.popups.cleanup();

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
        self.sync_surface_outputs();
        self.refresh_pointer_focus();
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
        if let Some(action) = matched_action
            && let Err(code) = self
                .runtime
                .block_on(self.backend.handle_key_action(action))
        {
            tracing::warn!(?action, %code, "built-in keybinding action failed");
        }
    }

    /// Notify both `ext-idle-notify-v1` and `/mnt/sys/input` of real physical input.
    pub fn record_physical_activity(&mut self) {
        self.idle_notifier_state.notify_activity(&self.seat);
        self.runtime.block_on(self.backend.record_physical_input());
    }

    /// Send Wayland frame-done callbacks to all mapped toplevel, layer, and popup surfaces.
    pub fn send_frame_callbacks(&self) {
        let time = self.elapsed_ms();
        for toplevel in self.mapped_toplevels.values() {
            let parent = toplevel.wl_surface();
            send_frames_surface_tree(parent, time);
            for (popup, _) in PopupManager::popups_for_surface(parent) {
                send_frames_surface_tree(popup.wl_surface(), time);
            }
        }
        for layer in &self.layer_surfaces {
            let parent = layer.surface.wl_surface();
            send_frames_surface_tree(parent, time);
            for (popup, _) in PopupManager::popups_for_surface(parent) {
                send_frames_surface_tree(popup.wl_surface(), time);
            }
        }
        if let CursorImageStatus::Surface(cursor_surface) = &self.cursor_status {
            send_frames_surface_tree(cursor_surface, time);
        }
    }

    /// Send Wayland frame-done callbacks only for mapped surfaces belonging to `output_name`
    /// (plus global layer/cursor surfaces), paced by that output's vblank/render completion.
    pub fn send_frame_callbacks_for_output(&self, output_name: &str) {
        let time = self.elapsed_ms();
        for (surface, _, owner_output) in self.stacked_render_targets() {
            if owner_output
                .as_deref()
                .is_none_or(|owner| owner == output_name)
            {
                send_frames_surface_tree(&surface, time);
            }
        }
        if let CursorImageStatus::Surface(cursor_surface) = &self.cursor_status {
            send_frames_surface_tree(cursor_surface, time);
        }
    }

    /// Return mapped `wlr-layer-shell-v1` `(WlSurface, WindowRect, Layer)` tuples.
    pub fn mapped_layer_render_targets(&self) -> Vec<(WlSurface, WindowRect, Layer)> {
        self.layer_surfaces
            .iter()
            .filter(|entry| surface_has_buffer(entry.surface.wl_surface()))
            .map(|entry| {
                (
                    entry.surface.wl_surface().clone(),
                    self.layer_surface_rect(entry),
                    entry.layer,
                )
            })
            .collect()
    }

    /// Refresh a tracked `wlr-layer-shell-v1` surface's committed [`Layer`] (e.g. after `set_layer`).
    pub(crate) fn refresh_layer_surface_on_commit(&mut self, surface: &WlSurface) {
        if let Some(entry) = self
            .layer_surfaces
            .iter_mut()
            .find(|e| e.surface.wl_surface() == surface)
        {
            let committed_layer = with_states(surface, |states| {
                states
                    .cached_state
                    .get::<LayerSurfaceCachedState>()
                    .current()
                    .layer
            });
            entry.layer = committed_layer;
        }
    }

    /// Configure a committed `wlr-layer-shell-v1` surface with its resolved output geometry
    /// whenever its resolved size differs from its last configured size.
    pub(crate) fn configure_layer_surface_if_needed(&self, surface: &WlSurface) {
        if let Some(entry) = self
            .layer_surfaces
            .iter()
            .find(|e| e.surface.wl_surface() == surface)
        {
            self.configure_layer_entry(entry);
        }
    }

    /// Reconfigure all tracked `wlr-layer-shell-v1` surfaces after output geometry changes.
    pub(crate) fn reconfigure_all_layer_surfaces(&self) {
        for entry in &self.layer_surfaces {
            self.configure_layer_entry(entry);
        }
    }

    fn configure_layer_entry(&self, entry: &TrackedLayerSurface) {
        let rect = self.layer_surface_rect(entry);
        let desired = Size::from((rect.width as i32, rect.height as i32));
        if entry.surface.current_state().size != Some(desired) {
            entry.surface.with_pending_state(|st| {
                st.size = Some(desired);
            });
            entry.surface.send_configure();
        }
    }

    pub(crate) fn clamp_pointer_to_outputs(&self, loc: Point<f64, Logical>) -> Point<f64, Logical> {
        let rects: Vec<(i32, i32, i32, i32)> = self
            .outputs
            .values()
            .map(|out| {
                let origin = out.current_location();
                let scale = out.current_scale().fractional_scale().max(0.25);
                let (phys_w, phys_h) = out
                    .current_mode()
                    .map(|m| (m.size.w.max(1), m.size.h.max(1)))
                    .unwrap_or((1920, 1080));
                let log_w = (f64::from(phys_w) / scale).round().max(1.0) as i32;
                let log_h = (f64::from(phys_h) / scale).round().max(1.0) as i32;
                (origin.x, origin.y, log_w, log_h)
            })
            .collect();
        clamp_point_to_output_rects(loc, &rects)
    }

    pub(crate) fn layer_surface_rect(&self, entry: &TrackedLayerSurface) -> WindowRect {
        let cached = with_states(entry.surface.wl_surface(), |states| {
            *states
                .cached_state
                .get::<LayerSurfaceCachedState>()
                .current()
        });
        let configured = entry.surface.current_state().size;
        let output = entry
            .output
            .as_ref()
            .and_then(Output::from_resource)
            .or_else(|| self.outputs.values().next().cloned());

        let (out_x, out_y, out_w, out_h) = match output {
            Some(out) => {
                let loc = out.current_location();
                let scale = out.current_scale().fractional_scale().max(0.25);
                let (phys_w, phys_h) = out
                    .current_mode()
                    .map(|m| (m.size.w.max(1), m.size.h.max(1)))
                    .unwrap_or((1920, 1080));
                let log_w = (f64::from(phys_w) / scale).round().max(1.0) as i32;
                let log_h = (f64::from(phys_h) / scale).round().max(1.0) as i32;
                if cached.exclusive_zone == ExclusiveZone::Neutral {
                    let insets = self
                        .runtime
                        .block_on(self.backend.output_exclusive_insets(&out.name()));
                    let usable_w = log_w
                        .saturating_sub(insets.left as i32 + insets.right as i32)
                        .max(1);
                    let usable_h = log_h
                        .saturating_sub(insets.top as i32 + insets.bottom as i32)
                        .max(1);
                    (
                        loc.x.saturating_add(insets.left as i32),
                        loc.y.saturating_add(insets.top as i32),
                        usable_w,
                        usable_h,
                    )
                } else {
                    (loc.x, loc.y, log_w, log_h)
                }
            }
            None => (0, 0, 1920, 1080),
        };

        let (x, width) = resolve_layer_axis(
            out_x,
            out_w,
            cached.anchor.contains(Anchor::LEFT),
            cached.anchor.contains(Anchor::RIGHT),
            cached.margin.left,
            cached.margin.right,
            cached.size.w,
            configured.map(|s| s.w),
        );
        let (y, height) = resolve_layer_axis(
            out_y,
            out_h,
            cached.anchor.contains(Anchor::TOP),
            cached.anchor.contains(Anchor::BOTTOM),
            cached.margin.top,
            cached.margin.bottom,
            cached.size.h,
            configured.map(|s| s.h),
        );
        WindowRect {
            x,
            y,
            width,
            height,
        }
    }

    /// Return `true` if any mapped layer surface currently requests `KeyboardInteractivity::Exclusive`.
    pub(crate) fn has_exclusive_layer_surface(&self) -> bool {
        self.top_exclusive_layer_surface().is_some()
    }

    fn top_exclusive_layer_surface(&self) -> Option<WlSurface> {
        for target_layer in [Layer::Overlay, Layer::Top, Layer::Bottom, Layer::Background] {
            for entry in self.layer_surfaces.iter().rev() {
                if entry.layer != target_layer {
                    continue;
                }
                let surf = entry.surface.wl_surface();
                if !surface_has_buffer(surf) {
                    continue;
                }
                let interactivity = with_states(surf, |states| {
                    states
                        .cached_state
                        .get::<LayerSurfaceCachedState>()
                        .current()
                        .keyboard_interactivity
                });
                if interactivity == KeyboardInteractivity::Exclusive {
                    return Some(surf.clone());
                }
            }
        }
        None
    }

    /// Reconcile seat keyboard focus with `wlr-layer-shell-v1` `Exclusive` and `OnDemand`
    /// surfaces, restoring backend toplevel focus when a focused layer unmaps or clears.
    pub(crate) fn reconcile_layer_keyboard_focus(&mut self) {
        if let Some(exclusive_surf) = self.top_exclusive_layer_surface() {
            self.focused_layer_surface = Some(exclusive_surf.clone());
            self.set_seat_focus(Some(exclusive_surf));
            return;
        }
        let Some(focused_layer) = self.focused_layer_surface.as_ref() else {
            return;
        };
        let still_focusable = self
            .layer_surfaces
            .iter()
            .any(|e| e.surface.wl_surface() == focused_layer)
            && surface_has_buffer(focused_layer)
            && with_states(focused_layer, |states| {
                states
                    .cached_state
                    .get::<LayerSurfaceCachedState>()
                    .current()
                    .keyboard_interactivity
                    == KeyboardInteractivity::OnDemand
            });
        if still_focusable {
            return;
        }
        self.focused_layer_surface = None;
        let next_focused = self
            .runtime
            .block_on(self.backend.win_status())
            .ok()
            .and_then(|status| status.focused_id);
        match next_focused {
            Some(id) => self.apply_focus_window(&id),
            None => self.set_seat_focus(None),
        }
    }

    pub(crate) fn surface_under_pointer(
        &self,
        location: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        for (surface, rect, owner_output) in self.stacked_render_targets() {
            if self.point_in_owning_output(location, owner_output.as_deref())
                && let Some(hit) = hit_test_surface_tree(&surface, location, rect)
            {
                return Some(hit);
            }
        }
        None
    }

    pub(crate) fn register_or_update_toplevel_on_commit(&mut self, surface: &WlSurface) {
        let Some(toplevel) = self
            .xdg_shell_state
            .toplevel_surfaces()
            .iter()
            .find(|tl| tl.wl_surface() == surface)
            .cloned()
        else {
            return;
        };

        let obj_id = surface.id();
        let has_buffer = surface_has_buffer(surface);

        if !has_buffer {
            if let Some(window_id) = self.surface_to_window.get(&obj_id).cloned() {
                // Null-buffer commit unmaps the toplevel per xdg_shell specification.
                self.unmap_window_id(&window_id);
            } else {
                // Initial bufferless commit: send configure without mapping into /mnt/sys/win yet.
                toplevel.send_configure();
            }
            return;
        }

        let (app_id, title) = read_toplevel_identity(surface);

        if let Some(window_id) = self.surface_to_window.get(&obj_id).cloned() {
            if let Err(code) = self.runtime.block_on(
                self.backend
                    .update_window_identity(&window_id, app_id, title),
            ) {
                tracing::debug!(window_id, %code, "failed to update window identity on commit");
            }
            return;
        }

        // First committed buffer maps the toplevel into AlanCompBackend and configures layout rect.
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
                self.reconcile_layer_keyboard_focus();
                if self.focused_layer_surface.is_some() {
                    self.sync_toplevel_activated_state(&window_id);
                } else {
                    self.apply_focus_window(&window_id);
                }
            }
            Err(code) => {
                tracing::warn!(window_id, %code, "failed to register Wayland toplevel in AlanCompBackend");
            }
        }
    }

    pub(crate) fn unmap_window_id(&mut self, window_id: &str) {
        if let Some(toplevel) = self.mapped_toplevels.remove(window_id) {
            self.leave_all_outputs(toplevel.wl_surface());
            self.surface_to_window.remove(&toplevel.wl_surface().id());
        }
        self.last_configured.remove(window_id);
        if let Err(code) = self.runtime.block_on(self.backend.remove_window(window_id)) {
            tracing::debug!(window_id, %code, "window already removed from AlanCompBackend");
        }

        // Reconcile Wayland seat keyboard/data-device focus with the backend's replacement window,
        // preserving active layer-shell focus (`Exclusive` or `OnDemand`).
        self.reconcile_layer_keyboard_focus();
        let next_focused = self
            .runtime
            .block_on(self.backend.win_status())
            .ok()
            .and_then(|status| status.focused_id);
        match next_focused {
            Some(next_id) => {
                if self.focused_layer_surface.is_some() {
                    self.sync_toplevel_activated_state(&next_id);
                } else {
                    self.apply_focus_window(&next_id);
                }
            }
            None => {
                if self.focused_layer_surface.is_none() {
                    self.set_seat_focus(None);
                }
            }
        }
        self.refresh_pointer_focus();
    }
}
