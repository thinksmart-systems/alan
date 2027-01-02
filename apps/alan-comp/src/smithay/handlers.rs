//! Wayland protocol handler trait implementations and `delegate_*!` glue for [`SmithayCompState`].
//!
//! Kept in a sibling module to keep `smithay/state.rs` well below the 1,000-line file cap.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::os::unix::io::OwnedFd;
use std::sync::LazyLock;
use std::time::Duration;

use alan_sysfs::{DisplayOutputMeta, SysCompositorBackend};

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::desktop::{
    PopupKeyboardGrab, PopupKind, PopupManager, PopupPointerGrab, PopupUngrabStrategy,
    find_popup_root_surface,
};
use smithay::input::pointer::{CursorImageStatus, Focus};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::{Logical, Rectangle, Serial, Size};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    CompositorClientState, CompositorHandler, CompositorState, is_sync_subsurface, with_states,
};
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier};
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
    set_data_device_focus,
};
use smithay::wayland::selection::ext_data_control::{DataControlHandler, DataControlState};
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::wayland::shell::wlr_layer::{
    KeyboardInteractivity, Layer, LayerSurface, LayerSurfaceCachedState, WlrLayerShellHandler,
    WlrLayerShellState,
};
use smithay::wayland::shell::xdg::decoration::XdgDecorationHandler;
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface, XdgShellHandler,
    XdgShellState,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::{
    delegate_compositor, delegate_data_device, delegate_dmabuf, delegate_ext_data_control,
    delegate_idle_notify, delegate_layer_shell, delegate_output, delegate_seat, delegate_shm,
    delegate_text_input_manager, delegate_xdg_decoration, delegate_xdg_shell,
};

use crate::smithay::helpers::{
    read_toplevel_identity, root_surface_of, send_frames_surface_tree, surface_has_buffer,
};
use crate::smithay::state::{ClientState, SmithayCompState, TrackedLayerSurface};

/// Fallback compositor client state returned if a Wayland client lacks attached [`ClientState`].
static FALLBACK_CLIENT_STATE: LazyLock<CompositorClientState> =
    LazyLock::new(CompositorClientState::default);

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
        self.popups.commit(surface);
        self.refresh_layer_surface_on_commit(surface);
        self.sync_layer_exclusive_zones();
        self.configure_layer_surface_if_needed(surface);
        self.register_or_update_toplevel_on_commit(surface);
        let root = root_surface_of(surface);
        if root != *surface
            && !is_sync_subsurface(surface)
            && let Some(window_id) = self.surface_to_window.get(&root.id()).cloned()
        {
            self.on_toplevel_surface_commit_bridge(&window_id, &root);
        }
        self.sync_popup_anchors_to_bridge();
        self.reconcile_layer_keyboard_focus();
        self.reconcile_lock_focus();
        self.sync_surface_outputs();
        self.refresh_pointer_focus();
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
        let greeter_size = if self.greeter_mode {
            self.primary_output_logical_size()
                .map(|(w, h)| Size::from((w as i32, h as i32)))
        } else {
            None
        };
        surface.with_pending_state(|st| {
            st.states.set(xdg_toplevel::State::Activated);
            if let Some(size) = greeter_size {
                st.size = Some(size);
            }
        });
        surface.send_configure();
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        let geometry = self.constrain_popup_geometry(&surface, positioner);
        surface.with_pending_state(|st| {
            st.geometry = geometry;
            st.positioner = positioner;
        });
        if let Err(err) = self.popups.track_popup(PopupKind::Xdg(surface.clone())) {
            tracing::debug!(error = ?err, "failed to track xdg_popup");
        }
        let _ = surface.send_configure();
        self.sync_popup_anchors_to_bridge();
    }

    fn grab(&mut self, surface: PopupSurface, seat: WlSeat, serial: Serial) {
        if self.is_session_locked() {
            return;
        }
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            return;
        };
        let popup = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&popup) else {
            return;
        };
        if let Ok(mut grab) = self.popups.grab_popup(root, popup, &seat, serial) {
            if let Some(keyboard) = seat.get_keyboard() {
                if keyboard.is_grabbed()
                    && !(keyboard.has_grab(serial)
                        || grab.previous_serial().is_some_and(|s| keyboard.has_grab(s)))
                {
                    grab.ungrab(PopupUngrabStrategy::All);
                    return;
                }
                keyboard.set_focus(self, grab.current_grab(), serial);
                keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
            }
            if let Some(pointer) = seat.get_pointer() {
                if pointer.is_grabbed()
                    && !(pointer.has_grab(serial)
                        || grab.previous_serial().is_some_and(|s| pointer.has_grab(s)))
                {
                    grab.ungrab(PopupUngrabStrategy::All);
                    return;
                }
                pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Clear);
            }
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        let geometry = self.constrain_popup_geometry(&surface, positioner);
        surface.with_pending_state(|st| {
            st.geometry = geometry;
            st.positioner = positioner;
        });
        surface.send_repositioned(token);
        self.sync_popup_anchors_to_bridge();
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        self.sync_toplevel_identity(&surface);
        self.on_toplevel_identity_changed_bridge(&surface);
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        self.sync_toplevel_identity(&surface);
        self.on_toplevel_identity_changed_bridge(&surface);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let obj_id = surface.wl_surface().id();
        if let Some(window_id) = self.surface_to_window.remove(&obj_id) {
            self.unmap_window_id(&window_id);
        }
        self.popups.cleanup();
    }

    fn popup_destroyed(&mut self, _surface: PopupSurface) {
        self.popups.cleanup();
        self.sync_popup_anchors_to_bridge();
    }
}

impl XdgDecorationHandler for SmithayCompState {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|st| {
            st.decoration_mode = Some(zxdg_toplevel_decoration_v1::Mode::ClientSide);
        });
        toplevel.send_configure();
    }

    fn request_mode(
        &mut self,
        toplevel: ToplevelSurface,
        _mode: zxdg_toplevel_decoration_v1::Mode,
    ) {
        toplevel.with_pending_state(|st| {
            st.decoration_mode = Some(zxdg_toplevel_decoration_v1::Mode::ClientSide);
        });
        toplevel.send_configure();
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|st| {
            st.decoration_mode = Some(zxdg_toplevel_decoration_v1::Mode::ClientSide);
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
        output: Option<WlOutput>,
        layer: Layer,
        namespace: String,
    ) {
        tracing::debug!(namespace, ?layer, "registered wlr-layer-shell surface");
        let wl_surface = surface.wl_surface().clone();
        self.layer_surfaces.push(TrackedLayerSurface {
            surface,
            layer,
            output,
        });
        self.configure_layer_surface_if_needed(&wl_surface);
    }

    fn new_popup(&mut self, _parent: LayerSurface, popup: PopupSurface) {
        if let Err(err) = self.popups.track_popup(PopupKind::Xdg(popup.clone())) {
            tracing::debug!(error = ?err, "failed to track layer-shell popup");
        }
        let _ = popup.send_configure();
    }

    fn layer_destroyed(&mut self, surface: LayerSurface) {
        self.leave_all_outputs(surface.wl_surface());
        self.layer_surfaces
            .retain(|existing| existing.surface.wl_surface() != surface.wl_surface());
        self.popups.cleanup();
        self.sync_layer_exclusive_zones();
        self.reconcile_layer_keyboard_focus();
        self.refresh_pointer_focus();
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

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursor_status = image;
    }
}

impl SelectionHandler for SmithayCompState {
    type SelectionUserData = ();

    fn new_selection(
        &mut self,
        ty: SelectionTarget,
        source: Option<SelectionSource>,
        _seat: Seat<Self>,
    ) {
        if ty != SelectionTarget::Clipboard {
            return;
        }
        let expected_gen = self.bump_clipboard_selection_gen();
        self.pending_clipboard_read = None;
        let Some(src) = source else {
            self.runtime
                .block_on(self.backend.update_clipboard(None, None, None, false));
            return;
        };
        let mimes = src.mime_types();
        if clipboard_mimes_indicate_sensitive(&mimes) {
            // Sensitive MIME advertised: never transfer payload bytes, scrub plaintext.
            self.runtime
                .block_on(self.backend.update_clipboard(None, None, None, true));
            return;
        }
        let preferred_mime = mimes
            .iter()
            .find(|m| m.as_str() == "text/plain;charset=utf-8")
            .or_else(|| mimes.iter().find(|m| m.as_str() == "text/plain"))
            .cloned();
        let Some(mime) = preferred_mime else {
            self.runtime
                .block_on(self.backend.update_clipboard(None, None, None, false));
            return;
        };
        // Defer requesting the client selection until after `new_selection` returns and Smithay
        // has installed the new selection source on the seat.
        self.pending_clipboard_read = Some((expected_gen, mime));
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
            && let Some(text) = self.clipboard_text()
            && let Ok(permit) = self.clipboard_io_permits.clone().try_acquire_owned()
        {
            let bytes = text.as_bytes().to_vec();
            self.runtime.spawn_blocking(move || {
                let _permit = permit;
                write_fd_with_timeout(fd, &bytes, Duration::from_secs(2));
            });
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

impl SmithayCompState {
    fn constrain_popup_geometry(
        &self,
        surface: &PopupSurface,
        positioner: PositionerState,
    ) -> Rectangle<i32, Logical> {
        let Some(parent) = surface.get_parent_surface() else {
            return positioner.get_geometry();
        };
        let (parent_origin_x, parent_origin_y, owner_output) = if let Some(tile) =
            self.tile_geometry_for_surface(&parent)
        {
            let owner = self
                .mapped_render_targets()
                .into_iter()
                .find(|(surf, _, _)| surf == &parent)
                .and_then(|(_, _, owner)| owner);
            (tile.screen_x, tile.screen_y, owner)
        } else {
            let stacked = self.stacked_render_targets();
            let Some((_, rect, owner)) = stacked.into_iter().find(|(surf, _, _)| surf == &parent)
            else {
                return positioner.get_geometry();
            };
            let parent_geom_loc = with_states(&parent, |states| {
                let mut guard = states.cached_state.get::<SurfaceCachedState>();
                guard.current().geometry.map(|g| g.loc).unwrap_or_default()
            });
            (
                rect.x.saturating_add(parent_geom_loc.x),
                rect.y.saturating_add(parent_geom_loc.y),
                owner,
            )
        };
        let output = owner_output
            .as_deref()
            .and_then(|name| self.outputs.get(name))
            .or_else(|| self.outputs.values().next());
        let Some(out) = output else {
            return positioner.get_geometry();
        };
        let loc = out.current_location();
        let scale = out.current_scale().fractional_scale().max(0.25);
        let (phys_w, phys_h) = out
            .current_mode()
            .map(|m| (m.size.w.max(1), m.size.h.max(1)))
            .unwrap_or((1920, 1080));
        let log_w = (f64::from(phys_w) / scale).round().max(1.0) as i32;
        let log_h = (f64::from(phys_h) / scale).round().max(1.0) as i32;
        let target: Rectangle<i32, Logical> = Rectangle::new(
            (
                loc.x.saturating_sub(parent_origin_x),
                loc.y.saturating_sub(parent_origin_y),
            )
                .into(),
            (log_w, log_h).into(),
        );
        positioner.get_unconstrained_geometry(target)
    }

    fn sync_toplevel_identity(&mut self, surface: &ToplevelSurface) {
        let wl_surface = surface.wl_surface();
        let Some(window_id) = self.surface_to_window.get(&wl_surface.id()).cloned() else {
            return;
        };
        let (app_id, title) = read_toplevel_identity(wl_surface);
        let _ = self.runtime.block_on(
            self.backend
                .update_window_identity(&window_id, app_id, title),
        );
    }

    /// Send Wayland frame-done callbacks to all mapped toplevel, layer, and popup surfaces
    /// (or exclusively to active lock surfaces while locked).
    pub fn send_frame_callbacks(&self) {
        let time = self.elapsed_ms();
        if self.is_session_locked() {
            for (surface, _, _) in self.locked_render_targets() {
                send_frames_surface_tree(&surface, time);
            }
            if let CursorImageStatus::Surface(cursor_surface) = &self.cursor_status {
                send_frames_surface_tree(cursor_surface, time);
            }
            return;
        }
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
        if !self.is_session_locked() && self.has_mapped_shell_window() {
            for (surface, _, owner_output) in self.mapped_render_targets() {
                if !self.is_shell_surface(&surface)
                    && owner_output
                        .as_deref()
                        .is_none_or(|owner| owner == output_name)
                {
                    send_frames_surface_tree(&surface, time);
                }
            }
        }
        if let CursorImageStatus::Surface(cursor_surface) = &self.cursor_status {
            send_frames_surface_tree(cursor_surface, time);
        }
    }

    /// Recompute non-overlapping horizontal `logical_x` origins across all connected outputs in
    /// stable name order after scale/mode/removal changes, mirroring updated origins into
    /// [`crate::AlanCompBackend`] and reconciling layers, toplevels, and pointer focus.
    pub(crate) fn reflow_output_positions(&mut self) {
        let mut names: Vec<String> = self.outputs.keys().cloned().collect();
        names.sort();
        let existing_meta: HashMap<String, DisplayOutputMeta> = self
            .runtime
            .block_on(self.backend.display_status())
            .map(|st| {
                st.outputs
                    .into_iter()
                    .map(|o| (o.name.clone(), o))
                    .collect()
            })
            .unwrap_or_default();

        let mut next_x: i32 = 0;
        for name in names {
            let Some(out) = self.outputs.get(&name) else {
                continue;
            };
            let scale = out.current_scale().fractional_scale().max(0.25);
            let (phys_w, phys_h, refresh_mhz) = out
                .current_mode()
                .map(|m| {
                    (
                        m.size.w.max(1) as u32,
                        m.size.h.max(1) as u32,
                        m.refresh.max(1) as u32,
                    )
                })
                .unwrap_or((1920, 1080, 60_000));
            let logical_w = (f64::from(phys_w) / scale).round().max(1.0) as i32;
            let new_loc = (next_x, 0);
            if out.current_location() != new_loc.into() {
                out.change_current_state(None, None, None, Some(new_loc.into()));
                let prev = existing_meta.get(&name);
                let _ = self.runtime.block_on(self.backend.register_output(
                    crate::layout::OutputConfig {
                        name: name.clone(),
                        width: phys_w,
                        height: phys_h,
                        refresh_mhz,
                        logical_x: next_x,
                        logical_y: 0,
                        scale: scale as f32,
                        enabled: prev.is_none_or(|m| m.enabled),
                        dpms_on: prev.and_then(|m| m.dpms_on).or(Some(true)),
                        brightness_percent: prev.and_then(|m| m.brightness_percent),
                    },
                ));
            }
            next_x = next_x.saturating_add(logical_w);
        }
        self.pointer_location = self.clamp_pointer_to_outputs(self.pointer_location);
        self.sync_layout_to_wayland();
        self.sync_layer_exclusive_zones();
        self.reconfigure_all_layer_surfaces();
        self.reconfigure_all_lock_surfaces();
        self.sync_surface_outputs();
        self.refresh_pointer_focus();
    }

    /// Return `true` if any mapped layer surface currently requests `KeyboardInteractivity::Exclusive`.
    pub(crate) fn has_exclusive_layer_surface(&self) -> bool {
        self.top_exclusive_layer_surface().is_some()
    }

    /// Return the topmost mapped layer surface requesting `KeyboardInteractivity::Exclusive`.
    pub(crate) fn top_exclusive_layer_surface(&self) -> Option<WlSurface> {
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
        if self.is_session_locked() {
            return;
        }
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
}

fn write_fd_with_timeout(fd: OwnedFd, bytes: &[u8], timeout: Duration) {
    use std::io::Write;
    use std::time::Instant;

    use smithay::reexports::rustix::event::{PollFd, PollFlags, Timespec, poll};
    use smithay::reexports::rustix::fs::{OFlags, fcntl_setfl};

    if fcntl_setfl(&fd, OFlags::NONBLOCK).is_err() {
        return;
    }
    let mut file = std::fs::File::from(fd);
    let deadline = Instant::now() + timeout;
    let mut written = 0usize;
    while written < bytes.len() {
        match file.write(&bytes[written..]) {
            Ok(0) => break,
            Ok(n) => written = written.saturating_add(n),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                let ts = Timespec {
                    tv_sec: rem.as_secs() as i64,
                    tv_nsec: rem.subsec_nanos() as i64,
                };
                let mut fds = [PollFd::new(&file, PollFlags::OUT)];
                match poll(&mut fds, Some(&ts)) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => continue,
                }
            }
            Err(_) => break,
        }
    }
}

fn clipboard_mimes_indicate_sensitive(mimes: &[String]) -> bool {
    mimes.iter().any(|m| {
        let lower = m.to_ascii_lowercase();
        lower == "x-kde-passwordmanagerhint"
            || lower.contains("password")
            || lower.contains("secret")
    })
}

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
