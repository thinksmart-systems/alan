//! Routed Shell input dispatch and Wayland buffer export (`DMA-BUF` / sealed `memfd`) for
//! [`super::surface_bridge::SurfaceBridgeServer`].
//!
//! Kept in a sibling module to keep `smithay/surface_bridge.rs` well below the 1,000-line cap.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::os::fd::OwnedFd;

use alan_sysfs::surface_bridge::{
    CompositorToShellMessage, DmaBufPlane, MAX_SURFACE_BRIDGE_FDS, MAX_SURFACE_DIMENSION,
    PopupSurfaceState, RoutedInputEvent, SurfaceBufferKind, SurfaceFrameDescriptor,
    SurfacePixelFormat, SurfaceTransform,
};
use alan_sysfs::{SysCompositorBackend, WinControlCommand, WindowRect};
use smithay::backend::allocator::{Buffer as AllocatorBuffer, Fourcc};
use smithay::backend::input::{Axis, AxisSource, ButtonState, KeyState};
use smithay::backend::renderer::utils::{Buffer as RendererBuffer, RendererSurfaceStateUserData};
use smithay::desktop::utils::under_from_surface_tree;
use smithay::desktop::{PopupManager, WindowSurfaceType};
use smithay::input::keyboard::{FilterResult, Keycode};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, SERIAL_COUNTER, Transform};
use smithay::wayland::compositor::{
    SubsurfaceCachedState, SurfaceAttributes, SurfaceData, TraversalAction, with_states,
    with_surface_tree_downward, with_surface_tree_upward,
};
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::shell::xdg::SurfaceCachedState;
use smithay::wayland::shm::with_buffer_contents;
use smithay::wayland::text_input::TextInputSeat;

use crate::smithay::helpers::{root_surface_of, surface_has_buffer};
use crate::smithay::state::SmithayCompState;
use crate::smithay::surface_bridge_shm::{
    TreeSurfaceBuffer, composite_shm_surface_tree_to_memfd, map_shm_format_to_pixel_format,
    map_smithay_transform, snapshot_shm_buffer_to_memfd,
};

impl SmithayCompState {
    pub(crate) fn handle_routed_input(&mut self, event: RoutedInputEvent) {
        if self.is_session_locked() {
            return;
        }
        self.record_physical_activity();
        match event {
            RoutedInputEvent::KeyboardFocus { window_id } => match window_id {
                Some(id)
                    if !self.is_shell_window(&id) && self.mapped_toplevels.contains_key(&id) =>
                {
                    let _ = self
                        .runtime
                        .block_on(self.backend.win_ctl(WinControlCommand::Focus {
                            window_id: id.clone(),
                        }));
                    self.apply_focus_window(&id);
                }
                None => self.set_seat_focus(None),
                Some(_) => {}
            },
            RoutedInputEvent::PointerMotion {
                window_id,
                x,
                y,
                time_ms,
            } => {
                self.route_pointer_motion_to_window(&window_id, x, y, time_ms);
            }
            RoutedInputEvent::PointerButton {
                window_id,
                button,
                pressed,
                time_ms,
            } => {
                if self.is_shell_window(&window_id)
                    || !self.mapped_toplevels.contains_key(&window_id)
                {
                    return;
                }
                self.release_shell_pointer_grab(time_ms);
                self.ensure_pointer_on_window(&window_id, time_ms);
                if pressed {
                    let _ = self
                        .runtime
                        .block_on(self.backend.win_ctl(WinControlCommand::Focus {
                            window_id: window_id.clone(),
                        }));
                    self.apply_focus_window(&window_id);
                }
                let serial = SERIAL_COUNTER.next_serial();
                let state = if pressed {
                    ButtonState::Pressed
                } else {
                    ButtonState::Released
                };
                if let Some(pointer) = self.seat.get_pointer() {
                    pointer.button(
                        self,
                        &ButtonEvent {
                            serial,
                            time: time_ms,
                            button,
                            state,
                        },
                    );
                    pointer.frame(self);
                }
            }
            RoutedInputEvent::PointerAxis {
                window_id,
                dx,
                dy,
                time_ms,
            } => {
                if self.is_shell_window(&window_id)
                    || !self.mapped_toplevels.contains_key(&window_id)
                {
                    return;
                }
                self.release_shell_pointer_grab(time_ms);
                self.ensure_pointer_on_window(&window_id, time_ms);
                let frame = AxisFrame::new(time_ms)
                    .source(AxisSource::Continuous)
                    .value(Axis::Horizontal, dx)
                    .value(Axis::Vertical, dy);
                if let Some(pointer) = self.seat.get_pointer() {
                    pointer.axis(self, frame);
                    pointer.frame(self);
                }
            }
            RoutedInputEvent::Key {
                window_id,
                keycode,
                pressed,
                time_ms,
            } => {
                if self.is_shell_window(&window_id)
                    || !self.mapped_toplevels.contains_key(&window_id)
                {
                    return;
                }
                let Some(wl_surface) = self
                    .mapped_toplevels
                    .get(&window_id)
                    .map(|tl| tl.wl_surface().clone())
                else {
                    return;
                };
                let needs_focus = self
                    .seat
                    .get_keyboard()
                    .and_then(|kbd| kbd.current_focus())
                    .as_ref()
                    != Some(&wl_surface);
                if needs_focus {
                    self.apply_focus_window(&window_id);
                }
                let serial = SERIAL_COUNTER.next_serial();
                let key_state = if pressed {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                };
                if let Some(keyboard) = self.seat.get_keyboard() {
                    // Wire `keycode` is a Linux evdev keycode; Smithay XKB adds +8 and subtracts 8
                    // when emitting `wl_keyboard.key`.
                    let _ = keyboard.input::<(), _>(
                        self,
                        Keycode::from(keycode.saturating_add(8)),
                        key_state,
                        serial,
                        time_ms,
                        |_, _, _| FilterResult::Forward,
                    );
                }
            }
            RoutedInputEvent::TextCommit { window_id, text } => {
                if self.is_shell_window(&window_id) {
                    return;
                }
                let Some(wl_surface) = self
                    .mapped_toplevels
                    .get(&window_id)
                    .map(|tl| tl.wl_surface().clone())
                else {
                    return;
                };
                let text_input = self.seat.text_input();
                if text_input.focus().as_ref() != Some(&wl_surface) {
                    text_input.leave();
                    text_input.set_focus(Some(wl_surface.clone()));
                    text_input.enter();
                }
                let mut committed = false;
                text_input.with_active_text_input(|ti, surf| {
                    if surf == &wl_surface {
                        ti.commit_string(Some(text.clone()));
                        committed = true;
                    }
                });
                if committed {
                    text_input.done(false);
                }
            }
        }
    }

    /// Release an active Smithay pointer grab (such as the implicit `ClickGrab` created when a
    /// physical mouse press hits the fullscreen `Board` Shell) before replaying routed tile
    /// pointer events onto an external window, without disturbing grabs owned by external clients.
    fn release_shell_pointer_grab(&mut self, time_ms: u32) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        if !pointer.is_grabbed() {
            return;
        }
        let grab_is_on_shell = pointer
            .grab_start_data()
            .and_then(|start| start.focus.map(|(surf, _)| surf))
            .or_else(|| pointer.current_focus())
            .is_some_and(|surf| self.is_shell_surface(&root_surface_of(&surf)));
        if grab_is_on_shell {
            let serial = SERIAL_COUNTER.next_serial();
            pointer.unset_grab(self, serial, time_ms);
        }
    }

    fn route_pointer_motion_to_window(&mut self, window_id: &str, x: f64, y: f64, time_ms: u32) {
        if self.is_shell_window(window_id) {
            return;
        }
        self.release_shell_pointer_grab(time_ms);
        let Some(wl_surface) = self
            .mapped_toplevels
            .get(window_id)
            .map(|tl| tl.wl_surface().clone())
        else {
            return;
        };
        let geom_loc = surface_geometry_loc(&wl_surface);
        let (tile_x, tile_y) = self
            .surface_bridge
            .tile_geometry(window_id)
            .map(|t| (f64::from(t.screen_x), f64::from(t.screen_y)))
            .unwrap_or((0.0, 0.0));
        let surface_origin: Point<f64, Logical> = (
            tile_x - f64::from(geom_loc.x),
            tile_y - f64::from(geom_loc.y),
        )
            .into();
        let location: Point<f64, Logical> = (tile_x + x, tile_y + y).into();
        self.pointer_location = location;

        let local_pt: Point<f64, Logical> =
            (x + f64::from(geom_loc.x), y + f64::from(geom_loc.y)).into();
        let under = under_from_surface_tree(&wl_surface, local_pt, (0, 0), WindowSurfaceType::ALL)
            .map(|(hit_surf, hit_origin)| {
                (
                    hit_surf,
                    Point::from((
                        surface_origin.x + f64::from(hit_origin.x),
                        surface_origin.y + f64::from(hit_origin.y),
                    )),
                )
            })
            .unwrap_or((wl_surface, surface_origin));

        let serial = SERIAL_COUNTER.next_serial();
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.motion(
                self,
                Some(under),
                &MotionEvent {
                    location,
                    serial,
                    time: time_ms,
                },
            );
            pointer.frame(self);
        }
    }

    fn ensure_pointer_on_window(&mut self, window_id: &str, time_ms: u32) {
        let Some(wl_surface) = self
            .mapped_toplevels
            .get(window_id)
            .map(|tl| tl.wl_surface().clone())
        else {
            return;
        };
        let already_on_window = self
            .seat
            .get_pointer()
            .and_then(|p| p.current_focus())
            .is_some_and(|focused| {
                focused == wl_surface
                    || self
                        .surface_to_window
                        .get(&root_surface_of(&focused).id())
                        .is_some_and(|id| id == window_id)
            });
        if !already_on_window {
            let (rel_x, rel_y) = self
                .surface_bridge
                .tile_geometry(window_id)
                .map(|tile| {
                    let max_x = f64::from(tile.width.saturating_sub(1));
                    let max_y = f64::from(tile.height.saturating_sub(1));
                    (
                        (self.pointer_location.x - f64::from(tile.screen_x)).clamp(0.0, max_x),
                        (self.pointer_location.y - f64::from(tile.screen_y)).clamp(0.0, max_y),
                    )
                })
                .unwrap_or((0.0, 0.0));
            self.route_pointer_motion_to_window(window_id, rel_x, rel_y, time_ms);
        }
    }

    /// Collect mapped child `wl_subsurface` trees belonging to bridged external toplevels that
    /// cannot be flattened into the exported tile frame on the CPU (any `DMA-BUF` child subsurface,
    /// or any mapped child subsurface of a `DMA-BUF` root). Returned in front-to-back stacking
    /// order so `stacked_render_targets()` composites them directly above the `Board` Shell at
    /// their tile's live screen coordinates. Skips hidden tiles and returns empty while locked.
    pub(crate) fn bridged_gpu_child_subsurfaces(
        &self,
        toplevels: &[(WlSurface, WindowRect, Option<String>)],
    ) -> Vec<(WlSurface, WindowRect, Option<String>)> {
        if self.is_locked_for_bridge() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (parent_surface, _, owner_output) in toplevels {
            if self.is_shell_surface(parent_surface) || !self.is_surface_exported(parent_surface) {
                continue;
            }
            let Some(tile) = self.tile_geometry_for_surface(parent_surface) else {
                continue;
            };
            if !tile.visible {
                continue;
            }
            let root_is_dmabuf =
                committed_buffer(parent_surface).is_some_and(|buf| get_dmabuf(&buf).is_ok());
            let root_geom_loc = surface_geometry_loc(parent_surface);
            let mut per_window: Vec<(WlSurface, WindowRect, Option<String>)> = Vec::new();

            with_surface_tree_downward(
                parent_surface,
                (0i32, 0i32),
                |surf, states, &(px, py)| {
                    if surf == parent_surface {
                        return TraversalAction::DoChildren((0, 0));
                    }
                    let Some(buf) = committed_buffer_from_states(states) else {
                        // Per Wayland wl_subsurface spec, an unmapped subsurface hides its subtree.
                        return TraversalAction::SkipChildren;
                    };
                    let (dx, dy) = subsurface_rel_loc(states);
                    let next = (px.saturating_add(dx), py.saturating_add(dy));
                    if root_is_dmabuf || get_dmabuf(&buf).is_ok() {
                        let scale = surface_scale_from_states(states);
                        let transform = surface_transform_from_states(states);
                        let (w, h) = buffer_logical_size(&buf, scale, transform)
                            .unwrap_or((tile.width.max(1), tile.height.max(1)));
                        // Pass parent's cumulative offset `(px, py)`: Smithay's
                        // `render_elements_from_surface_tree` and `under_from_surface_tree`
                        // apply `surf`'s own `SubsurfaceCachedState.location` (`dx, dy`).
                        per_window.push((
                            surf.clone(),
                            WindowRect {
                                x: tile
                                    .screen_x
                                    .saturating_add(px)
                                    .saturating_sub(root_geom_loc.x),
                                y: tile
                                    .screen_y
                                    .saturating_add(py)
                                    .saturating_sub(root_geom_loc.y),
                                width: w.max(1),
                                height: h.max(1),
                            },
                            owner_output.clone(),
                        ));
                        // Smithay `render_elements_from_surface_tree` renders `surf` and its
                        // descendants together, so stop recursing to avoid double-rendering.
                        return TraversalAction::SkipChildren;
                    }
                    TraversalAction::DoChildren(next)
                },
                |_, _, _| {},
                |_, _, _| true,
            );

            // `with_surface_tree_downward` already visits top-to-bottom (front-to-back), matching
            // `stacked_render_targets()` directly.
            out.extend(per_window);
        }
        out
    }

    /// Reconcile and emit `PopupAnchor` updates for active `xdg_popup` surfaces belonging to
    /// external windows whenever popups map, reposition, destroy, or their parent tile moves.
    pub(crate) fn sync_popup_anchors_to_bridge(&mut self) {
        if !self.surface_bridge.is_shell_connected() {
            return;
        }
        let mut current_popups: HashMap<String, PopupSurfaceState> = HashMap::new();
        let geometries: HashMap<String, WindowRect> = self
            .runtime
            .block_on(self.backend.window_geometries())
            .into_iter()
            .map(|(id, rect, _)| (id, rect))
            .collect();

        for (window_id, toplevel) in &self.mapped_toplevels {
            if self.is_shell_window(window_id) || !self.surface_bridge.is_window_exported(window_id)
            {
                continue;
            }
            let parent_surface = toplevel.wl_surface();
            let (base_x, base_y, parent_visible) =
                match self.surface_bridge.tile_geometry(window_id) {
                    Some(tile) => (tile.screen_x, tile.screen_y, tile.visible),
                    None => match geometries.get(window_id) {
                        Some(rect) => (rect.x, rect.y, true),
                        None => (0, 0, true),
                    },
                };
            for (popup, rel_loc) in PopupManager::popups_for_surface(parent_surface) {
                let popup_surface = popup.wl_surface();
                let geom = popup.geometry();
                let popup_id = format!("p-{}", popup_surface.id().protocol_id());
                let state = PopupSurfaceState {
                    popup_id: popup_id.clone(),
                    parent_window_id: window_id.clone(),
                    rect: WindowRect {
                        x: base_x.saturating_add(rel_loc.x).saturating_sub(geom.loc.x),
                        y: base_y.saturating_add(rel_loc.y).saturating_sub(geom.loc.y),
                        width: (geom.size.w.max(1) as u32).min(MAX_SURFACE_DIMENSION),
                        height: (geom.size.h.max(1) as u32).min(MAX_SURFACE_DIMENSION),
                    },
                    visible: parent_visible && surface_has_buffer(popup_surface),
                };
                current_popups.insert(popup_id, state);
            }
        }

        let mut to_send: Vec<PopupSurfaceState> = Vec::new();
        let removed_ids: Vec<String> = self
            .surface_bridge
            .emitted_popups
            .keys()
            .filter(|id| !current_popups.contains_key(*id))
            .cloned()
            .collect();
        for id in removed_ids {
            if let Some(mut prev) = self.surface_bridge.emitted_popups.remove(&id)
                && prev.visible
            {
                prev.visible = false;
                to_send.push(prev);
            }
        }
        for (id, state) in current_popups {
            if self.surface_bridge.emitted_popups.get(&id) != Some(&state) {
                self.surface_bridge.emitted_popups.insert(id, state.clone());
                to_send.push(state);
            }
        }
        for popup_state in to_send {
            self.send_bridge_msg(CompositorToShellMessage::PopupAnchor(popup_state));
        }
    }
}

fn surface_geometry_loc(surface: &WlSurface) -> Point<i32, Logical> {
    with_states(surface, |states| {
        let mut guard = states.cached_state.get::<SurfaceCachedState>();
        guard.current().geometry.map(|g| g.loc).unwrap_or_default()
    })
}

/// Read `xdg_surface` window geometry clamped to `(0, 0, buf_w, buf_h)` in buffer pixels.
/// Returns `None` when no geometry is set or it covers the entire buffer.
fn clamped_window_geometry_pixels(
    surface: &WlSurface,
    buf_w: u32,
    buf_h: u32,
    scale: i32,
) -> Option<WindowRect> {
    let geom = with_states(surface, |states| {
        let mut guard = states.cached_state.get::<SurfaceCachedState>();
        guard.current().geometry
    })?;
    let s = i64::from(scale.max(1));
    let bw = i64::from(buf_w);
    let bh = i64::from(buf_h);
    let x0 = i64::from(geom.loc.x).saturating_mul(s).clamp(0, bw);
    let y0 = i64::from(geom.loc.y).saturating_mul(s).clamp(0, bh);
    let x1 = i64::from(geom.loc.x)
        .saturating_add(i64::from(geom.size.w))
        .saturating_mul(s)
        .clamp(x0, bw);
    let y1 = i64::from(geom.loc.y)
        .saturating_add(i64::from(geom.size.h))
        .saturating_mul(s)
        .clamp(y0, bh);
    let w = u32::try_from(x1 - x0).ok()?;
    let h = u32::try_from(y1 - y0).ok()?;
    if w == 0 || h == 0 || (x0 == 0 && y0 == 0 && w == buf_w && h == buf_h) {
        return None;
    }
    Some(WindowRect {
        x: i32::try_from(x0).ok()?,
        y: i32::try_from(y0).ok()?,
        width: w,
        height: h,
    })
}

pub(crate) fn surface_buffer_scale(surface: &WlSurface) -> f32 {
    with_states(surface, |states| surface_scale_from_states(states) as f32)
}

fn surface_scale_from_states(states: &SurfaceData) -> i32 {
    let mut guard = states.cached_state.get::<SurfaceAttributes>();
    guard.current().buffer_scale.max(1)
}

fn surface_transform_from_states(states: &SurfaceData) -> SurfaceTransform {
    let mut guard = states.cached_state.get::<SurfaceAttributes>();
    let raw: Transform = guard.current().buffer_transform.into();
    map_smithay_transform(raw)
}

fn subsurface_rel_loc(states: &SurfaceData) -> (i32, i32) {
    let mut guard = states.cached_state.get::<SubsurfaceCachedState>();
    let loc = guard.current().location;
    (loc.x, loc.y)
}

fn committed_buffer_from_states(states: &SurfaceData) -> Option<RendererBuffer> {
    states
        .data_map
        .get::<RendererSurfaceStateUserData>()
        .and_then(|mutex| mutex.lock().ok())
        .and_then(|data| data.buffer().cloned())
}

fn committed_buffer(surface: &WlSurface) -> Option<RendererBuffer> {
    with_states(surface, committed_buffer_from_states)
}

fn buffer_logical_size(
    wl_buffer: &WlBuffer,
    scale: i32,
    transform: SurfaceTransform,
) -> Option<(u32, u32)> {
    let scale_u32 = u32::try_from(scale.max(1)).ok()?;
    let (raw_w, raw_h) = if let Ok(dmabuf) = get_dmabuf(wl_buffer) {
        (dmabuf.width(), dmabuf.height())
    } else {
        with_buffer_contents(wl_buffer, |_, _, data| {
            Some((
                u32::try_from(data.width).ok()?,
                u32::try_from(data.height).ok()?,
            ))
        })
        .ok()
        .flatten()?
    };
    let (w, h) = transform.transformed_size(raw_w, raw_h);
    Some((w.div_ceil(scale_u32).max(1), h.div_ceil(scale_u32).max(1)))
}

fn collect_surface_tree_buffers(root: &WlSurface) -> Vec<TreeSurfaceBuffer> {
    let mut entries = Vec::new();
    // `with_surface_tree_upward` (`reverse = false`) traverses bottom-to-top in painter's order
    // so above child `wl_subsurface`s composite on top of the root surface.
    with_surface_tree_upward(
        root,
        (0i32, 0i32),
        |surf, states, &(px, py)| {
            if surf != root && committed_buffer_from_states(states).is_none() {
                return TraversalAction::SkipChildren;
            }
            let (dx, dy) = if surf == root {
                (0, 0)
            } else {
                subsurface_rel_loc(states)
            };
            TraversalAction::DoChildren((px.saturating_add(dx), py.saturating_add(dy)))
        },
        |surf, states, &(px, py)| {
            let (dx, dy) = if surf == root {
                (0, 0)
            } else {
                subsurface_rel_loc(states)
            };
            if let Some(buffer) = committed_buffer_from_states(states) {
                entries.push(TreeSurfaceBuffer {
                    is_root: surf == root,
                    loc_x: px.saturating_add(dx),
                    loc_y: py.saturating_add(dy),
                    scale: surface_scale_from_states(states),
                    transform: surface_transform_from_states(states),
                    buffer,
                });
            }
        },
        |_, _, _| true,
    );
    entries
}

pub(crate) fn build_redacted_descriptor(
    window_id: &str,
    seq: u64,
    surface: &WlSurface,
    scale: f32,
) -> Option<SurfaceFrameDescriptor> {
    let buffer = committed_buffer(surface)?;
    let (raw_w, raw_h, format) = if let Ok(dmabuf) = get_dmabuf(&buffer) {
        let fmt = map_fourcc_to_pixel_format(dmabuf.format().code)
            .unwrap_or(SurfacePixelFormat::Xrgb8888);
        (dmabuf.width(), dmabuf.height(), fmt)
    } else {
        with_buffer_contents(&buffer, |_, _, data| {
            let w = u32::try_from(data.width).ok()?;
            let h = u32::try_from(data.height).ok()?;
            let fmt =
                map_shm_format_to_pixel_format(data.format).unwrap_or(SurfacePixelFormat::Xrgb8888);
            Some((w, h, fmt))
        })
        .ok()
        .flatten()?
    };
    if raw_w == 0 || raw_h == 0 || raw_w > MAX_SURFACE_DIMENSION || raw_h > MAX_SURFACE_DIMENSION {
        return None;
    }
    let (scale_i32, transform) = with_states(surface, |states| {
        (
            surface_scale_from_states(states),
            surface_transform_from_states(states),
        )
    });
    let (post_w, post_h) = transform.transformed_size(raw_w, raw_h);
    let (width, height) = clamped_window_geometry_pixels(surface, post_w, post_h, scale_i32)
        .map(|crop| (crop.width, crop.height))
        .unwrap_or((post_w, post_h));
    let stride = width.checked_mul(4)?;
    let size = stride.checked_mul(height)?;
    Some(SurfaceFrameDescriptor {
        window_id: window_id.to_string(),
        seq,
        width,
        height,
        scale,
        format,
        buffer: SurfaceBufferKind::Shm {
            stride,
            offset: 0,
            size,
        },
        content_rect: None,
        transform: SurfaceTransform::Normal,
        privacy_redacted: true,
    })
}

pub(crate) fn extract_surface_frame_for_export(
    window_id: &str,
    seq: u64,
    surface: &WlSurface,
    scale: f32,
) -> Option<(SurfaceFrameDescriptor, Vec<OwnedFd>, Option<RendererBuffer>)> {
    let tree = collect_surface_tree_buffers(surface);
    let root_entry = tree.iter().find(|entry| entry.is_root)?;

    // 1. Prefer zero-copy GPU DMA-BUF export when the root committed a dmabuf. Retain the
    //    Smithay `RendererBuffer` clone so `wl_buffer.release` is deferred until `ReleaseFrame`,
    //    and forward `root_entry.transform` + post-transform `content_rect` so the Shell's GPU
    //    paintable orients and crops the texture without CPU readback.
    if let Ok(dmabuf) = get_dmabuf(&root_entry.buffer) {
        let width = dmabuf.width();
        let height = dmabuf.height();
        if width == 0
            || height == 0
            || width > MAX_SURFACE_DIMENSION
            || height > MAX_SURFACE_DIMENSION
        {
            return None;
        }
        let fmt = dmabuf.format();
        let pixel_format = map_fourcc_to_pixel_format(fmt.code)?;
        let offsets: Vec<u32> = dmabuf.offsets().collect();
        let strides: Vec<u32> = dmabuf.strides().collect();
        let mut fds: Vec<OwnedFd> = Vec::new();
        for handle in dmabuf.handles() {
            fds.push(handle.try_clone_to_owned().ok()?);
        }
        if fds.is_empty()
            || fds.len() > MAX_SURFACE_BRIDGE_FDS
            || fds.len() != offsets.len()
            || fds.len() != strides.len()
        {
            return None;
        }
        let planes: Vec<DmaBufPlane> = offsets
            .into_iter()
            .zip(strides)
            .map(|(offset, stride)| DmaBufPlane { offset, stride })
            .collect();
        let (post_w, post_h) = root_entry.transform.transformed_size(width, height);
        let content_rect =
            clamped_window_geometry_pixels(surface, post_w, post_h, root_entry.scale);
        let desc = SurfaceFrameDescriptor {
            window_id: window_id.to_string(),
            seq,
            width,
            height,
            scale,
            format: pixel_format,
            buffer: SurfaceBufferKind::DmaBuf {
                fourcc: fmt.code as u32,
                modifier: u64::from(fmt.modifier),
                planes,
            },
            content_rect,
            transform: root_entry.transform,
            privacy_redacted: false,
        };
        desc.validate().ok()?;
        return Some((desc, fds, Some(root_entry.buffer.clone())));
    }

    // 2. Fallback: wl_shm surface. Apply each surface's `wl_surface.set_buffer_transform`,
    //    composite any mapped wl_shm child subsurfaces in bottom-to-top Z-order, and crop to
    //    `xdg_surface` window geometry directly into a sealed private `memfd`.
    let (raw_w, raw_h) = with_buffer_contents(&root_entry.buffer, |_, _, data| {
        let w = u32::try_from(data.width).ok()?;
        let h = u32::try_from(data.height).ok()?;
        (w > 0 && h > 0 && w <= MAX_SURFACE_DIMENSION && h <= MAX_SURFACE_DIMENSION)
            .then_some((w, h))
    })
    .ok()
    .flatten()?;
    let (post_w, post_h) = root_entry.transform.transformed_size(raw_w, raw_h);
    let crop = clamped_window_geometry_pixels(surface, post_w, post_h, root_entry.scale);
    let has_shm_child = tree
        .iter()
        .any(|entry| !entry.is_root && get_dmabuf(&entry.buffer).is_err());
    let (width, height, pixel_format, buffer_kind, memfd) = if has_shm_child {
        composite_shm_surface_tree_to_memfd(&tree, root_entry, post_w, post_h, crop)?
    } else {
        snapshot_shm_buffer_to_memfd(&root_entry.buffer, root_entry.transform, crop)?
    };
    let desc = SurfaceFrameDescriptor {
        window_id: window_id.to_string(),
        seq,
        width,
        height,
        scale,
        format: pixel_format,
        buffer: buffer_kind,
        content_rect: None,
        transform: SurfaceTransform::Normal,
        privacy_redacted: false,
    };
    desc.validate().ok()?;
    Some((desc, vec![memfd], None))
}

fn map_fourcc_to_pixel_format(fourcc: Fourcc) -> Option<SurfacePixelFormat> {
    match fourcc {
        Fourcc::Argb8888 => Some(SurfacePixelFormat::Argb8888),
        Fourcc::Xrgb8888 => Some(SurfacePixelFormat::Xrgb8888),
        Fourcc::Abgr8888 => Some(SurfacePixelFormat::Abgr8888),
        Fourcc::Xbgr8888 => Some(SurfacePixelFormat::Xbgr8888),
        _ => None,
    }
}
