//! Wayland `ext-session-lock-v1` handler, fail-closed lock isolation, and fullscreen `--greeter`
//! geometry helpers for [`SmithayCompState`] (`ADR-0076`, Task `3.3`).
//!
//! Security & fail-closed invariants:
//! - Single active session lock: concurrent lock requests are rejected immediately (`finished`).
//! - Immediate redaction: locking transitions [`crate::AlanCompBackend`] to `LockState::Locked`
//!   (updating `/mnt/sys/security/lock_state` and triggering zero-FD `privacy_redacted: true`
//!   exports on `sys-surface-bridge.sock`), drops all active grabs, and clears desktop focus.
//! - Render & input isolation: while locked, `stacked_render_targets()` returns ONLY mapped
//!   `LockSurface`s (any output lacking a mapped lock surface renders solid `#0c0e11`), keyboard
//!   and pointer focus are restricted strictly to active lock surfaces, and desktop keybindings /
//!   Shell-routed inputs are blocked.
//! - Fail-closed on lock client crash: if the lock client disconnects without `unlock_and_destroy`,
//!   the compositor STAYS LOCKED (`#0c0e11` blank screen, `LockState::Locked`, focus `None`) until
//!   a recovery lock client acquires and unlocks the session.

#![cfg(target_os = "linux")]

use std::collections::HashMap;

use alan_sysfs::{LockState, SysCompositorBackend, WindowRect};
use smithay::output::Output;
use smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_manager_v1::ExtSessionLockManagerV1;
use smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_surface_v1::ExtSessionLockSurfaceV1;
use smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::{
    self, ExtSessionLockV1,
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, Resource, delegate_dispatch,
    delegate_global_dispatch,
};
use smithay::utils::{SERIAL_COUNTER, Size};
use smithay::wayland::session_lock::{
    ExtLockSurfaceUserData, LockSurface, SessionLockHandler, SessionLockManagerGlobalData,
    SessionLockManagerState, SessionLockState, SessionLocker,
};

use crate::smithay::helpers::surface_has_buffer;
use crate::smithay::state::SmithayCompState;

/// Per-compositor `ext-session-lock-v1` state owned by [`SmithayCompState`].
#[derive(Debug, Default)]
pub(crate) struct ActiveSessionLock {
    /// Fail-closed lock flag: remains `true` even if `active_lock` disconnects without unlocking.
    locked: bool,
    /// Currently active `ext_session_lock_v1` resource, cleared when its client dies or unlocks.
    active_lock: Option<ExtSessionLockV1>,
    /// Active `ext_session_lock_surface_v1` handles keyed by Smithay output name.
    surfaces: HashMap<String, LockSurface>,
}

impl ActiveSessionLock {
    fn is_lock_holder_alive(&self) -> bool {
        self.active_lock.as_ref().is_some_and(Resource::is_alive)
    }
}

delegate_global_dispatch!(SmithayCompState: [
    ExtSessionLockManagerV1: SessionLockManagerGlobalData
] => SessionLockManagerState);

delegate_dispatch!(SmithayCompState: [
    ExtSessionLockManagerV1: ()
] => SessionLockManagerState);

delegate_dispatch!(SmithayCompState: [
    ExtSessionLockSurfaceV1: ExtLockSurfaceUserData
] => SessionLockManagerState);

// Guard `Request::UnlockAndDestroy` before delegating to Smithay 0.7.1, whose built-in handler
// calls `state.unlock()` even after posting `Error::InvalidUnlock` on a rejected lock object.
impl Dispatch<ExtSessionLockV1, SessionLockState> for SmithayCompState {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ExtSessionLockV1,
        request: ext_session_lock_v1::Request,
        data: &SessionLockState,
        dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if matches!(request, ext_session_lock_v1::Request::UnlockAndDestroy)
            && state.session_lock.active_lock.as_ref() != Some(resource)
        {
            resource.post_error(
                ext_session_lock_v1::Error::InvalidUnlock,
                "Session is not locked by this ext_session_lock_v1.",
            );
            return;
        }
        <SessionLockManagerState as Dispatch<ExtSessionLockV1, SessionLockState, Self>>::request(
            state, client, resource, request, data, dhandle, data_init,
        );
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        resource: &ExtSessionLockV1,
        _data: &SessionLockState,
    ) {
        if state.session_lock.locked && state.session_lock.active_lock.as_ref() == Some(resource) {
            state.handle_dead_lock_holder();
        }
    }
}

impl SessionLockHandler for SmithayCompState {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        self.reap_dead_lock_holder();

        if self.greeter_mode
            || (self.session_lock.locked && self.session_lock.is_lock_holder_alive())
        {
            // Dropping `confirmation` without calling `.lock()` sends `ext_session_lock_v1.finished`.
            drop(confirmation);
            return;
        }

        let lock_res = confirmation.ext_session_lock().clone();
        self.session_lock.locked = true;
        self.session_lock.active_lock = Some(lock_res);
        self.session_lock.surfaces.clear();
        self.focused_layer_surface = None;
        self.clear_seat_focus_and_grabs_for_lock();

        self.runtime
            .block_on(self.backend.set_lock_state(LockState::Locked));
        self.sync_lock_state_to_bridge_now();

        confirmation.lock();
        tracing::info!("Wayland session locked via ext-session-lock-v1");
    }

    fn unlock(&mut self) {
        if !self.session_lock.locked || !self.session_lock.is_lock_holder_alive() {
            return;
        }

        self.session_lock.locked = false;
        self.session_lock.active_lock = None;
        self.session_lock.surfaces.clear();

        self.runtime
            .block_on(self.backend.set_lock_state(LockState::Unlocked));
        self.sync_lock_state_to_bridge_now();

        self.restore_unlocked_focus();
        self.sync_surface_outputs();
        self.refresh_pointer_focus();
        tracing::info!("Wayland session unlocked via ext-session-lock-v1");
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        if !self.session_lock.locked {
            return;
        }
        let active_client_id = self
            .session_lock
            .active_lock
            .as_ref()
            .and_then(Resource::client)
            .map(|client| client.id());
        let surface_client_id = surface.wl_surface().client().map(|client| client.id());
        if active_client_id.is_none() || surface_client_id != active_client_id {
            tracing::warn!("ignoring ext_session_lock_surface_v1 from non-active lock client");
            return;
        }
        let Some(smithay_output) = Output::from_resource(&output) else {
            return;
        };
        let output_name = smithay_output.name();
        if self
            .session_lock
            .surfaces
            .get(&output_name)
            .is_some_and(LockSurface::alive)
        {
            tracing::warn!(
                output = %output_name,
                "ignoring duplicate ext_session_lock_surface_v1 for output with active lock surface"
            );
            return;
        }
        let (_, _, log_w, log_h) = output_logical_rect(&smithay_output);
        surface.with_pending_state(|st| {
            st.size = Some(Size::from((log_w, log_h)));
        });
        // Smithay calls `lock_surface.send_configure()` immediately after `new_surface()` returns.
        self.session_lock.surfaces.insert(output_name, surface);
        self.sync_surface_outputs();
    }
}

impl SmithayCompState {
    /// Return `true` while an `ext-session-lock-v1` lock is active (including fail-closed blank
    /// state after a crashed lock client).
    pub fn is_session_locked(&self) -> bool {
        self.session_lock.locked
    }

    /// Enable or disable isolated fullscreen `--greeter` mode.
    pub fn set_greeter_mode(&mut self, enabled: bool) {
        self.greeter_mode = enabled;
    }

    /// Return `true` when running as an isolated `--greeter` compositor.
    pub fn is_greeter_mode(&self) -> bool {
        self.greeter_mode
    }

    /// Reap dead lock holders or destroyed lock surfaces while preserving fail-closed lock state.
    pub(crate) fn reconcile_session_lock(&mut self) {
        self.reap_dead_lock_holder();
        if !self.session_lock.locked {
            return;
        }
        self.session_lock
            .surfaces
            .retain(|name, ls| ls.alive() && self.outputs.contains_key(name));
        self.reconcile_lock_focus();
    }

    fn reap_dead_lock_holder(&mut self) {
        if let Some(ref lock) = self.session_lock.active_lock
            && !lock.is_alive()
        {
            self.handle_dead_lock_holder();
        }
    }

    fn handle_dead_lock_holder(&mut self) {
        tracing::warn!(
            "ext-session-lock-v1 client disconnected without unlock; keeping session locked (fail-closed)"
        );
        self.session_lock.active_lock = None;
        self.session_lock.surfaces.clear();
        self.clear_seat_focus_and_grabs_for_lock();
        self.runtime
            .block_on(self.backend.set_lock_state(LockState::Locked));
        self.sync_lock_state_to_bridge_now();
    }

    /// Return mapped `LockSurface` render targets covering each output's full logical bounds.
    /// Outputs without a mapped lock surface are omitted so renderers present solid `#0c0e11`.
    pub(crate) fn locked_render_targets(&self) -> Vec<(WlSurface, WindowRect, Option<String>)> {
        let mut names: Vec<&String> = self.session_lock.surfaces.keys().collect();
        names.sort();
        let mut out = Vec::with_capacity(names.len());
        for name in names {
            let Some(lock_surface) = self.session_lock.surfaces.get(name) else {
                continue;
            };
            if !lock_surface.alive() {
                continue;
            }
            let wl_surface = lock_surface.wl_surface();
            if !surface_has_buffer(wl_surface) {
                continue;
            }
            let Some(smithay_output) = self.outputs.get(name) else {
                continue;
            };
            let (x, y, width, height) = output_logical_rect(smithay_output);
            out.push((
                wl_surface.clone(),
                WindowRect {
                    x,
                    y,
                    width,
                    height,
                },
                Some(name.clone()),
            ));
        }
        out
    }

    /// Restrict keyboard/text-input focus strictly to an active mapped `LockSurface` while locked.
    pub(crate) fn reconcile_lock_focus(&mut self) {
        if !self.session_lock.locked {
            return;
        }
        let targets = self.locked_render_targets();
        let current_focus = self.seat.get_keyboard().and_then(|kbd| kbd.current_focus());
        if let Some(ref focused) = current_focus
            && targets.iter().any(|(surf, _, _)| surf == focused)
        {
            return;
        }
        let preferred = targets
            .iter()
            .find(|(_, rect, _)| {
                let x0 = f64::from(rect.x);
                let y0 = f64::from(rect.y);
                let x1 = x0 + f64::from(rect.width);
                let y1 = y0 + f64::from(rect.height);
                self.pointer_location.x >= x0
                    && self.pointer_location.x < x1
                    && self.pointer_location.y >= y0
                    && self.pointer_location.y < y1
            })
            .or_else(|| targets.first())
            .map(|(surf, _, _)| surf.clone());
        if current_focus != preferred {
            self.set_seat_focus(preferred);
            self.refresh_pointer_focus();
        }
    }

    /// Re-configure all active `LockSurface`s after output hotplug, mode, or scale changes.
    pub(crate) fn reconfigure_all_lock_surfaces(&mut self) {
        if !self.session_lock.locked {
            return;
        }
        for (name, lock_surface) in &self.session_lock.surfaces {
            if !lock_surface.alive() {
                continue;
            }
            if let Some(smithay_output) = self.outputs.get(name) {
                let (_, _, log_w, log_h) = output_logical_rect(smithay_output);
                lock_surface.with_pending_state(|st| {
                    st.size = Some(Size::from((log_w, log_h)));
                });
                lock_surface.send_configure();
            }
        }
    }

    /// Drop any `LockSurface` bound to a disconnected output while keeping the session locked.
    pub(crate) fn on_output_removed_lock(&mut self, output_name: &str) {
        self.session_lock.surfaces.remove(output_name);
        if self.session_lock.locked {
            self.reconcile_lock_focus();
        }
    }

    /// Return full logical `(width, height)` of the lexicographically first registered output for
    /// initial `--greeter` `xdg_toplevel` configuration (eliminating initial resize flicker).
    pub(crate) fn primary_output_logical_size(&self) -> Option<(u32, u32)> {
        let output = self
            .outputs
            .iter()
            .min_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, o)| o)?;
        let (_, _, width, height) = output_logical_rect(output);
        Some((width, height))
    }

    /// Return full output `(WindowRect, Option<output_name>)` for fullscreen `--greeter` toplevels.
    pub(crate) fn greeter_fullscreen_rect(
        &self,
        window_id: &str,
    ) -> Option<(WindowRect, Option<String>)> {
        if !self.greeter_mode {
            return None;
        }
        let owner_name = self
            .runtime
            .block_on(self.backend.window_render_geometries())
            .into_iter()
            .find(|(id, _, _, _)| id == window_id)
            .and_then(|(_, out, _, _)| out);
        let output = owner_name
            .as_deref()
            .and_then(|name| self.outputs.get(name))
            .or_else(|| {
                self.outputs
                    .iter()
                    .min_by(|(a, _), (b, _)| a.cmp(b))
                    .map(|(_, o)| o)
            })?;
        let (x, y, width, height) = output_logical_rect(output);
        Some((
            WindowRect {
                x,
                y,
                width,
                height,
            },
            Some(output.name()),
        ))
    }

    fn clear_seat_focus_and_grabs_for_lock(&mut self) {
        let serial = SERIAL_COUNTER.next_serial();
        let time = self.elapsed_ms();
        if let Some(pointer) = self.seat.get_pointer() {
            if pointer.is_grabbed() {
                pointer.unset_grab(self, serial, time);
            }
            pointer.motion(
                self,
                None,
                &smithay::input::pointer::MotionEvent {
                    location: self.pointer_location,
                    serial,
                    time,
                },
            );
            pointer.frame(self);
        }
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.unset_grab(self);
        }
        self.set_seat_focus(None);
    }

    fn restore_unlocked_focus(&mut self) {
        if let Some(exclusive_surf) = self.top_exclusive_layer_surface() {
            self.focused_layer_surface = Some(exclusive_surf.clone());
            self.set_seat_focus(Some(exclusive_surf));
            return;
        }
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

pub(crate) fn output_logical_rect(output: &Output) -> (i32, i32, u32, u32) {
    let loc = output.current_location();
    let scale = output.current_scale().fractional_scale().max(0.25);
    let (phys_w, phys_h) = output
        .current_mode()
        .map(|m| (m.size.w.max(1), m.size.h.max(1)))
        .unwrap_or((1920, 1080));
    let log_w = (f64::from(phys_w) / scale).round().max(1.0) as u32;
    let log_h = (f64::from(phys_h) / scale).round().max(1.0) as u32;
    (loc.x, loc.y, log_w, log_h)
}
