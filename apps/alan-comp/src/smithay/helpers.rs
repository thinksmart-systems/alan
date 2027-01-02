//! Pure geometry, hit-testing, key-translation, and surface-tree helpers for [`super::state::SmithayCompState`].
//!
//! Kept in a sibling module to keep `smithay/state.rs` well below the 1,000-line file cap.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use alan_sysfs::{SysCompositorBackend, WinControlCommand, WindowRect};
use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent,
    KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
};
use smithay::backend::libinput::LibinputInputBackend;
use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
use smithay::desktop::utils::under_from_surface_tree;
use smithay::desktop::{PopupManager, WindowSurfaceType};
use smithay::input::keyboard::{Keysym, ModifiersState, keysyms};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorImageStatus, MotionEvent, RelativeMotionEvent,
};
use smithay::output::Output;
use smithay::reexports::rustix::pipe::{PipeFlags, pipe_with};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, SERIAL_COUNTER};
use smithay::wayland::compositor::{
    SurfaceAttributes, TraversalAction, get_parent, with_states, with_surface_tree_downward,
};
use smithay::wayland::selection::data_device::request_data_device_client_selection;
use smithay::wayland::shell::wlr_layer::{
    Anchor, ExclusiveZone, KeyboardInteractivity, Layer, LayerSurfaceCachedState,
};
use smithay::wayland::shell::xdg::{SurfaceCachedState, XdgToplevelSurfaceData};

use crate::config::{KeyCombo, KeyModifiers};
use crate::layout::ExclusiveInsets;
use crate::smithay::state::SmithayCompState;

impl SmithayCompState {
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

    /// Process a relative pointer motion delta (used by `libinput` on DRM), clamping the
    /// resulting location into connected logical output bounds.
    pub fn handle_pointer_motion_relative(
        &mut self,
        delta: Point<f64, Logical>,
        delta_unaccel: Point<f64, Logical>,
        utime: u64,
        time: u32,
    ) {
        self.record_physical_activity();
        let next = self.pointer_location + delta;
        self.pointer_location = self.clamp_pointer_to_outputs(next);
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

    /// Re-sync seat pointer focus to whichever surface currently lies beneath `pointer_location`
    /// without bumping physical idle activity.
    pub(crate) fn refresh_pointer_focus(&mut self) {
        let location = self.pointer_location;
        let under = self.surface_under_pointer(location);
        let serial = SERIAL_COUNTER.next_serial();
        let time = self.elapsed_ms();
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

    /// Drain a deferred client clipboard read scheduled by `SelectionHandler::new_selection()`
    /// once Smithay has finished installing the new selection on the seat.
    pub(crate) fn drain_pending_clipboard_read(&mut self) {
        let Some((expected_gen, mime)) = self.pending_clipboard_read.take() else {
            return;
        };
        let Ok((read_fd, write_fd)) = pipe_with(PipeFlags::CLOEXEC) else {
            return;
        };
        if request_data_device_client_selection(&self.seat, mime, write_fd).is_err() {
            return;
        }
        let Ok(permit) = self.clipboard_io_permits.clone().try_acquire_owned() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let selection_gen = Arc::clone(&self.clipboard_selection_gen);
        let runtime = self.runtime.clone();
        self.runtime.spawn_blocking(move || {
            let _permit = permit;
            const MAX_CLIPBOARD_BYTES: usize = 64 * 1024;
            let cancel_gen = Arc::clone(&selection_gen);
            let next_text = read_fd_with_timeout_and_cancel(
                read_fd,
                MAX_CLIPBOARD_BYTES + 1,
                Duration::from_secs(2),
                move || cancel_gen.try_lock().is_ok_and(|g| *g != expected_gen),
            )
            .filter(|buf| buf.len() <= MAX_CLIPBOARD_BYTES)
            .and_then(|buf| String::from_utf8(buf).ok());
            runtime.block_on(async {
                let current = selection_gen.lock().await;
                if *current == expected_gen {
                    backend.update_clipboard(next_text, None, None, false).await;
                }
            });
        });
    }

    /// Process a pointer button event, applying click-to-focus (respecting layer-shell
    /// `KeyboardInteractivity::Exclusive` and `OnDemand`) before forwarding.
    pub fn handle_pointer_button(&mut self, button: u32, state: ButtonState, time: u32) {
        self.record_physical_activity();
        self.refresh_pointer_focus();
        if state == ButtonState::Pressed {
            if self.is_session_locked() {
                if let Some((hit, _)) = self.surface_under_pointer(self.pointer_location) {
                    self.set_seat_focus(Some(root_surface_of(&hit)));
                }
            } else if !self.has_exclusive_layer_surface() {
                if let Some(layer_surface) =
                    self.focusable_layer_under_pointer(self.pointer_location)
                {
                    self.focused_layer_surface = Some(layer_surface.clone());
                    self.set_seat_focus(Some(layer_surface));
                } else if let Some(window_id) = self.window_id_under_pointer(self.pointer_location)
                {
                    if let Err(code) =
                        self.runtime
                            .block_on(self.backend.win_ctl(WinControlCommand::Focus {
                                window_id: window_id.clone(),
                            }))
                    {
                        tracing::debug!(window_id, %code, "click-to-focus backend update skipped");
                    }
                    self.apply_focus_window(&window_id);
                }
            }
        }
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

    /// Convert a backend pointer-axis event into a Wayland [`AxisFrame`].
    pub fn handle_pointer_axis_event<B, E>(&mut self, event: &E)
    where
        B: InputBackend,
        E: PointerAxisEvent<B>,
    {
        let source = event.source();
        let mut frame = AxisFrame::new(event.time_msec()).source(source);
        for axis in [Axis::Horizontal, Axis::Vertical] {
            let v120 = event.amount_v120(axis);
            let value = event
                .amount(axis)
                .or_else(|| v120.map(|steps| steps * 15.0 / 120.0));
            if let Some(amount) = value {
                frame = frame.value(axis, amount);
                if source == AxisSource::Finger && amount == 0.0 {
                    frame = frame.stop(axis);
                }
            }
            if source == AxisSource::Wheel
                && let Some(steps) = v120
            {
                frame = frame.v120(axis, steps as i32);
            }
        }
        self.handle_pointer_axis(frame);
    }

    /// Process a pointer scroll axis frame.
    pub fn handle_pointer_axis(&mut self, frame: AxisFrame) {
        self.record_physical_activity();
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.axis(self, frame);
            pointer.frame(self);
        }
    }

    /// Recompute per-output `wlr-layer-shell-v1` exclusive-zone edge insets from all mapped
    /// layer surfaces and propagate them into [`crate::AlanCompBackend`].
    pub(crate) fn sync_layer_exclusive_zones(&self) {
        let mut per_output: HashMap<String, ExclusiveInsets> = self
            .outputs
            .keys()
            .map(|name| (name.clone(), ExclusiveInsets::default()))
            .collect();
        let fallback_output = self.outputs.keys().next().cloned();
        for entry in &self.layer_surfaces {
            let surf = entry.surface.wl_surface();
            if !surface_has_buffer(surf) {
                continue;
            }
            let target_output = entry
                .output
                .as_ref()
                .and_then(Output::from_resource)
                .map(|o| o.name())
                .or_else(|| fallback_output.clone());
            let Some(out_name) = target_output else {
                continue;
            };
            let Some(insets) = per_output.get_mut(&out_name) else {
                continue;
            };
            let (anchor, zone) = with_states(surf, |states| {
                let mut cached = states.cached_state.get::<LayerSurfaceCachedState>();
                let current = cached.current();
                (current.anchor, current.exclusive_zone)
            });
            if let ExclusiveZone::Exclusive(px) = zone
                && px > 0
            {
                let top = anchor.contains(Anchor::TOP);
                let bottom = anchor.contains(Anchor::BOTTOM);
                let left = anchor.contains(Anchor::LEFT);
                let right = anchor.contains(Anchor::RIGHT);
                if top && !bottom && left == right {
                    insets.top = insets.top.saturating_add(px);
                } else if bottom && !top && left == right {
                    insets.bottom = insets.bottom.saturating_add(px);
                } else if left && !right && top == bottom {
                    insets.left = insets.left.saturating_add(px);
                } else if right && !left && top == bottom {
                    insets.right = insets.right.saturating_add(px);
                }
            }
        }
        let mut any_changed = false;
        for (out_name, insets) in per_output {
            if self
                .runtime
                .block_on(self.backend.set_output_exclusive_insets(&out_name, insets))
            {
                any_changed = true;
            }
        }
        if any_changed {
            self.reconfigure_all_layer_surfaces();
        }
    }

    /// Return the layer `WlSurface` under `location` if it accepts `OnDemand` or `Exclusive` focus.
    pub(crate) fn focusable_layer_under_pointer(
        &self,
        location: Point<f64, Logical>,
    ) -> Option<WlSurface> {
        let (hit_surface, _) = self.surface_under_pointer(location)?;
        let root_surface = root_surface_of(&hit_surface);
        let entry = self
            .layer_surfaces
            .iter()
            .find(|e| e.surface.wl_surface() == &root_surface)?;
        let interactivity = with_states(&root_surface, |states| {
            states
                .cached_state
                .get::<LayerSurfaceCachedState>()
                .current()
                .keyboard_interactivity
        });
        match interactivity {
            KeyboardInteractivity::OnDemand | KeyboardInteractivity::Exclusive => {
                Some(entry.surface.wl_surface().clone())
            }
            KeyboardInteractivity::None => None,
        }
    }

    pub(crate) fn window_id_under_pointer(&self, location: Point<f64, Logical>) -> Option<String> {
        let (hit_surface, _) = self.surface_under_pointer(location)?;
        let root_surface = root_surface_of(&hit_surface);
        if let Some(id) = self.surface_to_window.get(&root_surface.id()) {
            return Some(id.clone());
        }
        for (id, toplevel) in &self.mapped_toplevels {
            for (popup, _) in PopupManager::popups_for_surface(toplevel.wl_surface()) {
                if popup.wl_surface() == &root_surface {
                    return Some(id.clone());
                }
            }
        }
        None
    }

    /// Return mapped `(WlSurface, WindowRect, Option<owning_output>)` tuples for toplevel rendering
    /// and hit-testing, translating each toplevel's surface origin by `-xdg_surface.geometry.loc`.
    pub fn mapped_render_targets(&self) -> Vec<(WlSurface, WindowRect, Option<String>)> {
        let geometries = self
            .runtime
            .block_on(self.backend.window_render_geometries());
        let mut out = Vec::with_capacity(geometries.len());
        for (id, mut output_name, mut rect, _) in geometries {
            if let Some(toplevel) = self.mapped_toplevels.get(&id) {
                if let Some((greeter_rect, greeter_out)) = self.greeter_fullscreen_rect(&id) {
                    rect = greeter_rect;
                    output_name = greeter_out;
                } else if let Some((shell_rect, shell_out)) = self.shell_fullscreen_rect(&id) {
                    rect = shell_rect;
                    output_name = shell_out;
                }
                let surface = toplevel.wl_surface().clone();
                let geom_loc = with_states(&surface, |states| {
                    states
                        .cached_state
                        .get::<SurfaceCachedState>()
                        .current()
                        .geometry
                        .map(|g| g.loc)
                        .unwrap_or_default()
                });
                rect.x = rect.x.saturating_sub(geom_loc.x);
                rect.y = rect.y.saturating_sub(geom_loc.y);
                out.push((surface, rect, output_name));
            }
        }
        out
    }

    /// Return all mapped Wayland surfaces in canonical front-to-back stacking order:
    /// `Overlay popups -> Overlay layers -> Top popups -> Top layers -> toplevel popups ->
    /// toplevels -> Bottom popups -> Bottom layers -> Background popups -> Background layers`.
    pub fn stacked_render_targets(&self) -> Vec<(WlSurface, WindowRect, Option<String>)> {
        if self.is_session_locked() {
            return self.locked_render_targets();
        }
        let layers = self.mapped_layer_render_targets();
        let toplevels = self.mapped_render_targets();
        let mut out = Vec::with_capacity(layers.len() + toplevels.len());
        for target_layer in [Layer::Overlay, Layer::Top] {
            self.push_layer_popups(&mut out, target_layer);
            for (layer_surface, rect, layer) in layers.iter().rev() {
                if *layer == target_layer {
                    out.push((layer_surface.clone(), *rect, None));
                }
            }
        }
        self.push_toplevel_popups(&mut out, &toplevels);
        if self.has_mapped_shell_window() {
            // Keep any un-bridged external fallback windows (e.g. unsupported DMA-BUF formats)
            // rendered and clickable in front of the fullscreen Board Shell window, while
            // suppressing external toplevels that are actively exported into Board tiles.
            out.extend(
                toplevels
                    .iter()
                    .filter(|(surf, _, _)| {
                        !self.is_shell_surface(surf) && !self.is_surface_exported(surf)
                    })
                    .cloned(),
            );
            out.extend(self.bridged_gpu_child_subsurfaces(&toplevels));
            out.extend(
                toplevels
                    .into_iter()
                    .filter(|(surf, _, _)| self.is_shell_surface(surf)),
            );
        } else {
            out.extend(toplevels);
        }
        for target_layer in [Layer::Bottom, Layer::Background] {
            self.push_layer_popups(&mut out, target_layer);
            for (layer_surface, rect, layer) in layers.iter().rev() {
                if *layer == target_layer {
                    out.push((layer_surface.clone(), *rect, None));
                }
            }
        }
        out
    }

    fn push_toplevel_popups(
        &self,
        out: &mut Vec<(WlSurface, WindowRect, Option<String>)>,
        toplevels: &[(WlSurface, WindowRect, Option<String>)],
    ) {
        for (parent_surface, parent_rect, owner_output) in toplevels {
            let (base_x, base_y) = match self.tile_geometry_for_surface(parent_surface) {
                Some(tile) if !tile.visible => continue,
                Some(tile) => (tile.screen_x, tile.screen_y),
                None => {
                    let parent_geom_loc = with_states(parent_surface, |states| {
                        states
                            .cached_state
                            .get::<SurfaceCachedState>()
                            .current()
                            .geometry
                            .map(|g| g.loc)
                            .unwrap_or_default()
                    });
                    (
                        parent_rect.x.saturating_add(parent_geom_loc.x),
                        parent_rect.y.saturating_add(parent_geom_loc.y),
                    )
                }
            };
            for (popup, rel_loc) in PopupManager::popups_for_surface(parent_surface) {
                let geom = popup.geometry();
                out.push((
                    popup.wl_surface().clone(),
                    WindowRect {
                        x: base_x.saturating_add(rel_loc.x).saturating_sub(geom.loc.x),
                        y: base_y.saturating_add(rel_loc.y).saturating_sub(geom.loc.y),
                        width: geom.size.w.max(1) as u32,
                        height: geom.size.h.max(1) as u32,
                    },
                    owner_output.clone(),
                ));
            }
        }
    }

    pub(crate) fn point_in_owning_output(
        &self,
        location: Point<f64, Logical>,
        owner_output: Option<&str>,
    ) -> bool {
        let Some(name) = owner_output else {
            return true;
        };
        let Some(out) = self.outputs.get(name) else {
            return false;
        };
        let origin = out.current_location();
        let scale = out.current_scale().fractional_scale().max(0.25);
        let (phys_w, phys_h) = out
            .current_mode()
            .map(|m| (m.size.w.max(1), m.size.h.max(1)))
            .unwrap_or((1920, 1080));
        let log_w = (f64::from(phys_w) / scale).round().max(1.0);
        let log_h = (f64::from(phys_h) / scale).round().max(1.0);
        let x0 = f64::from(origin.x);
        let y0 = f64::from(origin.y);
        location.x >= x0 && location.x < x0 + log_w && location.y >= y0 && location.y < y0 + log_h
    }

    /// Synchronize `wl_surface.enter` / `wl_surface.leave` across all mapped toplevels, layer
    /// surfaces, popups, and client cursor surfaces so HiDPI clients receive output scale updates.
    pub(crate) fn sync_surface_outputs(&self) {
        let output_bounds: Vec<(&Output, i32, i32, i32, i32)> = self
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
                (out, origin.x, origin.y, log_w, log_h)
            })
            .collect();

        for (surface, rect, owner_output) in self.stacked_render_targets() {
            sync_surface_tree_outputs(&surface, rect, owner_output.as_deref(), &output_bounds);
        }
        if !self.is_session_locked() && self.has_mapped_shell_window() {
            for (surface, rect, owner_output) in self.mapped_render_targets() {
                if !self.is_shell_surface(&surface) {
                    sync_surface_tree_outputs(
                        &surface,
                        rect,
                        owner_output.as_deref(),
                        &output_bounds,
                    );
                }
            }
        }
        if let CursorImageStatus::Surface(cursor_surface) = &self.cursor_status {
            let cursor_rect = WindowRect {
                x: self.pointer_location.x.round() as i32,
                y: self.pointer_location.y.round() as i32,
                width: 64,
                height: 64,
            };
            sync_surface_tree_outputs(cursor_surface, cursor_rect, None, &output_bounds);
        }
    }

    /// Notify a surface tree that it has left every registered output (e.g. on unmap).
    pub(crate) fn leave_all_outputs(&self, surface: &WlSurface) {
        for output in self.outputs.values() {
            leave_surface_tree_output(surface, output);
        }
    }

    /// Notify all mapped surfaces that they have left a disconnecting output.
    pub(crate) fn leave_output_for_all_surfaces(&self, output: &Output) {
        for (surface, _, _) in self.stacked_render_targets() {
            leave_surface_tree_output(&surface, output);
        }
        for toplevel in self.mapped_toplevels.values() {
            leave_surface_tree_output(toplevel.wl_surface(), output);
        }
        if let CursorImageStatus::Surface(cursor_surface) = &self.cursor_status {
            leave_surface_tree_output(cursor_surface, output);
        }
    }

    fn push_layer_popups(
        &self,
        out: &mut Vec<(WlSurface, WindowRect, Option<String>)>,
        target_layer: Layer,
    ) {
        for layer in self.layer_surfaces.iter().rev() {
            if layer.layer != target_layer {
                continue;
            }
            let layer_rect = self.layer_surface_rect(layer);
            let owner_output = layer
                .output
                .as_ref()
                .and_then(Output::from_resource)
                .map(|o| o.name());
            for (popup, rel_loc) in PopupManager::popups_for_surface(layer.surface.wl_surface()) {
                let geom = popup.geometry();
                out.push((
                    popup.wl_surface().clone(),
                    WindowRect {
                        x: layer_rect
                            .x
                            .saturating_add(rel_loc.x)
                            .saturating_sub(geom.loc.x),
                        y: layer_rect
                            .y
                            .saturating_add(rel_loc.y)
                            .saturating_sub(geom.loc.y),
                        width: geom.size.w.max(1) as u32,
                        height: geom.size.h.max(1) as u32,
                    },
                    owner_output.clone(),
                ));
            }
        }
    }
}

fn sync_surface_tree_outputs(
    surface: &WlSurface,
    rect: WindowRect,
    owner_output: Option<&str>,
    outputs: &[(&Output, i32, i32, i32, i32)],
) {
    with_surface_tree_downward(
        surface,
        (),
        |_, _, &()| TraversalAction::DoChildren(()),
        |surf, _, &()| {
            for &(output, ox, oy, ow, oh) in outputs {
                if owner_output.is_some_and(|owner| owner != output.name()) {
                    output.leave(surf);
                    continue;
                }
                let local_x = rect.x.saturating_sub(ox);
                let local_y = rect.y.saturating_sub(oy);
                if rect_intersects_output(local_x, local_y, rect.width, rect.height, ow, oh) {
                    output.enter(surf);
                } else {
                    output.leave(surf);
                }
            }
        },
        |_, _, &()| true,
    );
}

fn leave_surface_tree_output(surface: &WlSurface, output: &Output) {
    with_surface_tree_downward(
        surface,
        (),
        |_, _, &()| TraversalAction::DoChildren(()),
        |surf, _, &()| {
            output.leave(surf);
        },
        |_, _, &()| true,
    );
}

/// Hit-test a surface tree (including subsurfaces and input regions) at `location`.
pub(crate) fn hit_test_surface_tree(
    surface: &WlSurface,
    location: Point<f64, Logical>,
    rect: WindowRect,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    under_from_surface_tree(surface, location, (rect.x, rect.y), WindowSurfaceType::ALL)
        .map(|(hit, hit_loc)| (hit, (f64::from(hit_loc.x), f64::from(hit_loc.y)).into()))
}

/// Walk subsurface parent pointers to recover the owning root `wl_surface`.
pub(crate) fn root_surface_of(surface: &WlSurface) -> WlSurface {
    let mut current = surface.clone();
    while let Some(parent) = get_parent(&current) {
        current = parent;
    }
    current
}

/// Resolve 1D logical `(position, size)` for a `wlr-layer-shell-v1` surface along one axis.
#[allow(
    clippy::too_many_arguments,
    reason = "1D layer-shell axis layout takes origin, extent, anchors, margins, and requested/configured sizes"
)]
pub(crate) fn resolve_layer_axis(
    origin: i32,
    extent: i32,
    anchor_start: bool,
    anchor_end: bool,
    margin_start: i32,
    margin_end: i32,
    requested: i32,
    configured: Option<i32>,
) -> (i32, u32) {
    let stretched = extent
        .saturating_sub(margin_start)
        .saturating_sub(margin_end)
        .max(1);
    let size = if requested > 0 {
        requested
    } else if anchor_start && anchor_end {
        stretched
    } else if let Some(cfg) = configured
        && cfg > 0
    {
        cfg
    } else {
        stretched
    };

    let pos = match (anchor_start, anchor_end) {
        (true, true) => origin
            .saturating_add(margin_start)
            .saturating_add(stretched.saturating_sub(size) / 2),
        (true, false) => origin.saturating_add(margin_start),
        (false, true) => origin
            .saturating_add(extent)
            .saturating_sub(size)
            .saturating_sub(margin_end),
        (false, false) => origin.saturating_add(extent.saturating_sub(size) / 2),
    };
    (pos, size.max(1) as u32)
}

/// Return `true` if `surface` currently has a committed buffer attached.
pub(crate) fn surface_has_buffer(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        states
            .data_map
            .get::<RendererSurfaceStateUserData>()
            .and_then(|mutex| mutex.lock().ok())
            .is_some_and(|data| data.buffer().is_some())
    })
}

/// Read `(app_id, title)` from an `xdg_toplevel` surface's committed role attributes.
pub(crate) fn read_toplevel_identity(surface: &WlSurface) -> (Option<String>, Option<String>) {
    with_states(surface, |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|mutex| mutex.lock().ok())
            .map(|data| (data.app_id.clone(), data.title.clone()))
            .unwrap_or((None, None))
    })
}

/// Drain and complete all pending Wayland frame callbacks across a surface tree.
pub(crate) fn send_frames_surface_tree(surface: &WlSurface, time: u32) {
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

/// Detect Linux VT switch chords (`XF86_Switch_VT_1..12` or `Ctrl+Alt+F1..F12`).
pub(crate) fn vt_switch_target(modifiers: &ModifiersState, sym: Keysym) -> Option<i32> {
    let raw = sym.raw();
    if (0x1008_fe01..=0x1008_fe0c).contains(&raw) {
        return Some((raw - 0x1008_fe00) as i32);
    }
    if modifiers.ctrl && modifiers.alt && (0xffbe..=0xffc9).contains(&raw) {
        return Some((raw - 0xffbd) as i32);
    }
    None
}

/// Clamp a logical pointer coordinate into the containing or nearest connected output's bounds.
pub(crate) fn clamp_point_to_output_rects(
    loc: Point<f64, Logical>,
    rects: &[(i32, i32, i32, i32)],
) -> Point<f64, Logical> {
    if rects.is_empty() {
        return (loc.x.max(0.0), loc.y.max(0.0)).into();
    }
    for &(rx, ry, rw, rh) in rects {
        let x0 = f64::from(rx);
        let y0 = f64::from(ry);
        let x1 = x0 + f64::from(rw.max(1));
        let y1 = y0 + f64::from(rh.max(1));
        if loc.x >= x0 && loc.x < x1 && loc.y >= y0 && loc.y < y1 {
            return loc;
        }
    }
    let mut best = loc;
    let mut best_dist_sq = f64::INFINITY;
    for &(rx, ry, rw, rh) in rects {
        let x0 = f64::from(rx);
        let y0 = f64::from(ry);
        let x_max = x0 + f64::from(rw.saturating_sub(1).max(0));
        let y_max = y0 + f64::from(rh.saturating_sub(1).max(0));
        let cx = loc.x.clamp(x0, x_max);
        let cy = loc.y.clamp(y0, y_max);
        let dx = loc.x - cx;
        let dy = loc.y - cy;
        let dist_sq = dx * dx + dy * dy;
        if dist_sq < best_dist_sq {
            best_dist_sq = dist_sq;
            best = (cx, cy).into();
        }
    }
    best
}

/// Return `true` if a local-output rectangle intersects `(0, 0, out_w, out_h)`.
pub(crate) fn rect_intersects_output(
    local_x: i32,
    local_y: i32,
    width: u32,
    height: u32,
    out_w: i32,
    out_h: i32,
) -> bool {
    let right = local_x.saturating_add(width.min(i32::MAX as u32) as i32);
    let bottom = local_y.saturating_add(height.min(i32::MAX as u32) as i32);
    local_x < out_w && right > 0 && local_y < out_h && bottom > 0
}

/// Dispatch a `libinput` HID event into [`SmithayCompState`].
pub(crate) fn dispatch_libinput_event(
    state: &mut SmithayCompState,
    event: InputEvent<LibinputInputBackend>,
) {
    match event {
        InputEvent::Keyboard { event } => {
            state.handle_keyboard_input(event.key_code(), event.state(), event.time_msec());
        }
        InputEvent::PointerMotion { event } => {
            state.handle_pointer_motion_relative(
                event.delta(),
                event.delta_unaccel(),
                event.time(),
                event.time_msec(),
            );
        }
        InputEvent::PointerMotionAbsolute { event } => {
            let mut bounds: Option<(i32, i32, i32, i32)> = None;
            for out in state.outputs.values() {
                let loc = out.current_location();
                let scale = out.current_scale().fractional_scale().max(0.25);
                let (phys_w, phys_h) = out
                    .current_mode()
                    .map(|m| (m.size.w.max(1), m.size.h.max(1)))
                    .unwrap_or((1920, 1080));
                let log_w = (f64::from(phys_w) / scale).round().max(1.0) as i32;
                let log_h = (f64::from(phys_h) / scale).round().max(1.0) as i32;
                let (x1, y1) = (loc.x.saturating_add(log_w), loc.y.saturating_add(log_h));
                bounds = Some(match bounds {
                    Some((bx0, by0, bx1, by1)) => {
                        (bx0.min(loc.x), by0.min(loc.y), bx1.max(x1), by1.max(y1))
                    }
                    None => (loc.x, loc.y, x1, y1),
                });
            }
            let (x0, y0, x1, y1) = bounds.unwrap_or((0, 0, 1920, 1080));
            let pos = event.position_transformed(((x1 - x0).max(1), (y1 - y0).max(1)).into());
            let loc = state
                .clamp_pointer_to_outputs((pos.x + f64::from(x0), pos.y + f64::from(y0)).into());
            state.handle_pointer_motion_absolute(loc, event.time_msec());
        }
        InputEvent::PointerButton { event } => {
            state.handle_pointer_button(event.button_code(), event.state(), event.time_msec());
        }
        InputEvent::PointerAxis { event } => {
            state.handle_pointer_axis_event(&event);
        }
        _ => {}
    }
}

fn is_internal_panel_output(output_name: &str) -> bool {
    output_name.starts_with("eDP-")
        || output_name.starts_with("LVDS-")
        || output_name.starts_with("DSI-")
}

fn write_backlight_dir(dir: &std::path::Path, percent: u8) -> bool {
    let clamped = u64::from(percent.min(100));
    let Ok(raw_max) = std::fs::read_to_string(dir.join("max_brightness")) else {
        return false;
    };
    let Ok(max_val) = raw_max.trim().parse::<u64>() else {
        return false;
    };
    if max_val == 0 {
        return false;
    }
    let target = (max_val.saturating_mul(clamped).saturating_add(50)) / 100;
    std::fs::write(dir.join("brightness"), format!("{target}\n")).is_ok()
}

/// Apply a `0..=100` brightness percentage to the `/sys/class/backlight/*` device associated with
/// `output_name`. Matches DRM connector parents (`cardN-<output_name>`), falling back to a single
/// non-connector platform backlight ONLY for internal panel outputs (`eDP-*`/`LVDS-*`/`DSI-*`).
/// Never writes to an unrelated backlight for external outputs.
pub(crate) fn apply_sysfs_backlight_percent(output_name: &str, percent: u8) -> bool {
    let Ok(entries) = std::fs::read_dir("/sys/class/backlight") else {
        return false;
    };
    let suffix = format!("-{output_name}");
    let mut platform_fallbacks = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        let dev_basename = std::fs::canonicalize(dir.join("device"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
        if let Some(ref base) = dev_basename {
            if base.starts_with("card") && base.ends_with(&suffix) {
                return write_backlight_dir(&dir, percent);
            }
            if base.starts_with("card") && base.contains('-') {
                // Belongs to a different DRM connector; never touch it.
                continue;
            }
        }
        platform_fallbacks.push(dir);
    }
    if is_internal_panel_output(output_name) && platform_fallbacks.len() == 1 {
        return write_backlight_dir(&platform_fallbacks[0], percent);
    }
    false
}

/// Read up to `max_bytes` from a non-blocking pipe `OwnedFd` with a strict wall-clock deadline
/// and cooperative cancellation check so stalled clients never hold permits or block shutdown.
pub(crate) fn read_fd_with_timeout_and_cancel(
    fd: std::os::unix::io::OwnedFd,
    max_bytes: usize,
    timeout: std::time::Duration,
    is_cancelled: impl Fn() -> bool,
) -> Option<Vec<u8>> {
    use std::io::Read;
    use std::time::{Duration, Instant};

    use smithay::reexports::rustix::event::{PollFd, PollFlags, Timespec, poll};
    use smithay::reexports::rustix::fs::{OFlags, fcntl_setfl};

    if fcntl_setfl(&fd, OFlags::NONBLOCK).is_err() {
        return None;
    }
    let mut file = std::fs::File::from(fd);
    let deadline = Instant::now() + timeout;
    let slice = Duration::from_millis(50);
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];

    while out.len() < max_bytes {
        if is_cancelled() {
            return None;
        }
        let max_read = (max_bytes - out.len()).min(chunk.len());
        match file.read(&mut chunk[..max_read]) {
            Ok(0) => return Some(out),
            Ok(n) => out.extend_from_slice(&chunk[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                let rem = deadline.checked_duration_since(Instant::now())?;
                let wait = rem.min(slice);
                let ts = Timespec {
                    tv_sec: wait.as_secs() as i64,
                    tv_nsec: wait.subsec_nanos() as i64,
                };
                let mut fds = [PollFd::new(&file, PollFlags::IN)];
                match poll(&mut fds, Some(&ts)) {
                    Ok(_) => continue,
                    Err(_) => return None,
                }
            }
            Err(_) => return None,
        }
    }
    Some(out)
}

/// Translate a Smithay `(ModifiersState, Keysym)` pair into an AlanOS [`KeyCombo`].
pub(crate) fn key_combo_from_smithay(modifiers: &ModifiersState, sym: Keysym) -> Option<KeyCombo> {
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
