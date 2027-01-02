//! Routed Shell input dispatch and Wayland buffer export (`DMA-BUF` / sealed `memfd`) for
//! [`super::surface_bridge::SurfaceBridgeServer`].
//!
//! Kept in a sibling module to keep `smithay/surface_bridge.rs` well below the 1,000-line cap.

#![cfg(target_os = "linux")]

use std::io::{Seek, SeekFrom, Write};
use std::os::fd::OwnedFd;

use alan_sysfs::surface_bridge::{
    DmaBufPlane, MAX_SURFACE_BRIDGE_FDS, MAX_SURFACE_DIMENSION, RoutedInputEvent,
    SurfaceBufferKind, SurfaceFrameDescriptor, SurfacePixelFormat, SurfaceTransform,
};
use alan_sysfs::{SysCompositorBackend, WinControlCommand, WindowRect};
use smithay::backend::allocator::{Buffer as AllocatorBuffer, Fourcc};
use smithay::backend::input::{Axis, AxisSource, ButtonState, KeyState};
use smithay::backend::renderer::utils::{Buffer as RendererBuffer, RendererSurfaceStateUserData};
use smithay::desktop::WindowSurfaceType;
use smithay::desktop::utils::under_from_surface_tree;
use smithay::input::keyboard::{FilterResult, Keycode};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::reexports::rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, SERIAL_COUNTER};
use smithay::wayland::compositor::{
    SubsurfaceCachedState, SurfaceAttributes, SurfaceData, TraversalAction, with_states,
    with_surface_tree_downward, with_surface_tree_upward,
};
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::shell::xdg::SurfaceCachedState;
use smithay::wayland::shm::with_buffer_contents;
use smithay::wayland::text_input::TextInputSeat;

use crate::smithay::helpers::root_surface_of;
use crate::smithay::state::SmithayCompState;

/// Maximum `wl_shm` snapshot payload copied into a sealed `memfd` (128 MiB).
const MAX_SHM_SNAPSHOT_BYTES: usize = 128 * 1024 * 1024;

impl SmithayCompState {
    pub(crate) fn handle_routed_input(&mut self, event: RoutedInputEvent) {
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
            if self.is_shell_surface(parent_surface) {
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
                        let (w, h) = buffer_logical_size(&buf, scale)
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

fn buffer_logical_size(wl_buffer: &WlBuffer, scale: i32) -> Option<(u32, u32)> {
    let scale_u32 = u32::try_from(scale.max(1)).ok()?;
    let (w, h) = if let Ok(dmabuf) = get_dmabuf(wl_buffer) {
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
    Some((w.div_ceil(scale_u32).max(1), h.div_ceil(scale_u32).max(1)))
}

struct TreeSurfaceBuffer {
    is_root: bool,
    loc_x: i32,
    loc_y: i32,
    scale: i32,
    buffer: RendererBuffer,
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
    let (width, height, format) = if let Ok(dmabuf) = get_dmabuf(&buffer) {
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
    if width == 0 || height == 0 || width > MAX_SURFACE_DIMENSION || height > MAX_SURFACE_DIMENSION
    {
        return None;
    }
    let scale_i32 = with_states(surface, surface_scale_from_states);
    let (width, height) = clamped_window_geometry_pixels(surface, width, height, scale_i32)
        .map(|crop| (crop.width, crop.height))
        .unwrap_or((width, height));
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
    //    Smithay `RendererBuffer` clone so `wl_buffer.release` is deferred until `ReleaseFrame`.
    //    (Any mapped child subsurfaces of a DMA-BUF root are overlaid via
    //    `bridged_gpu_child_subsurfaces()` in `stacked_render_targets()`.)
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
        let content_rect = clamped_window_geometry_pixels(surface, width, height, root_entry.scale);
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
            transform: SurfaceTransform::Normal,
            privacy_redacted: false,
        };
        desc.validate().ok()?;
        return Some((desc, fds, Some(root_entry.buffer.clone())));
    }

    // 2. Fallback: wl_shm surface. Composite any mapped wl_shm child subsurfaces in bottom-to-top
    //    Z-order onto a geometry-aligned canvas before sealing into a private memfd; crop single-
    //    surface wl_shm buffers directly to xdg_surface window geometry when set.
    let has_shm_child = tree
        .iter()
        .any(|entry| !entry.is_root && get_dmabuf(&entry.buffer).is_err());
    let (width, height, pixel_format, buffer_kind, memfd) = if has_shm_child {
        composite_shm_surface_tree_to_memfd(surface, &tree, root_entry)?
    } else {
        snapshot_shm_buffer_to_memfd(surface, &root_entry.buffer, root_entry.scale)?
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

#[allow(
    unsafe_code,
    reason = "Smithay with_buffer_contents exposes the wl_shm pool mapping as (*const u8, usize) valid for the closure duration"
)]
fn read_shm_buffer_pixels(
    wl_buffer: &WlBuffer,
) -> Option<(u32, u32, u32, SurfacePixelFormat, Vec<u8>)> {
    with_buffer_contents(wl_buffer, |ptr, pool_len, data| {
        let width = u32::try_from(data.width).ok()?;
        let height = u32::try_from(data.height).ok()?;
        let stride = u32::try_from(data.stride).ok()?;
        let offset = usize::try_from(data.offset).ok()?;
        if width == 0
            || height == 0
            || width > MAX_SURFACE_DIMENSION
            || height > MAX_SURFACE_DIMENSION
        {
            return None;
        }
        let format = map_shm_format_to_pixel_format(data.format)?;
        let min_stride = u64::from(width).checked_mul(4)?;
        if u64::from(stride) < min_stride {
            return None;
        }
        let byte_len_u64 = u64::from(stride).checked_mul(u64::from(height))?;
        let byte_len = usize::try_from(byte_len_u64).ok()?;
        if byte_len == 0 || byte_len > MAX_SHM_SNAPSHOT_BYTES || u32::try_from(byte_len).is_err() {
            return None;
        }
        let end = offset.checked_add(byte_len)?;
        if end > pool_len {
            return None;
        }
        // SAFETY: `with_buffer_contents` guarantees `ptr` points to `pool_len` readable bytes
        // of the client's `wl_shm` pool mapping for the duration of this closure (guarded by
        // Smithay's SIGBUS handler), and we verified `offset + byte_len <= pool_len`.
        let bytes = unsafe { std::slice::from_raw_parts(ptr.add(offset), byte_len) }.to_vec();
        Some((width, height, stride, format, bytes))
    })
    .ok()
    .flatten()
}

fn write_sealed_memfd(pixels: &[u8]) -> Option<OwnedFd> {
    let memfd = memfd_create(
        "alan-comp-surface-frame",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )
    .ok()?;
    let mut file = std::fs::File::from(memfd);
    file.write_all(pixels).ok()?;
    file.seek(SeekFrom::Start(0)).ok()?;
    let owned_fd: OwnedFd = file.into();
    let _ = fcntl_add_seals(
        &owned_fd,
        SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL,
    );
    Some(owned_fd)
}

fn snapshot_shm_buffer_to_memfd(
    surface: &WlSurface,
    wl_buffer: &WlBuffer,
    root_scale: i32,
) -> Option<(u32, u32, SurfacePixelFormat, SurfaceBufferKind, OwnedFd)> {
    let (width, height, stride, format, pixels) = read_shm_buffer_pixels(wl_buffer)?;
    if let Some(crop) = clamped_window_geometry_pixels(surface, width, height, root_scale) {
        let crop_stride = crop.width.checked_mul(4)?;
        let crop_size_u64 = u64::from(crop_stride).checked_mul(u64::from(crop.height))?;
        let crop_size = usize::try_from(crop_size_u64).ok()?;
        let mut cropped = Vec::with_capacity(crop_size);
        let src_stride = stride as usize;
        let x_bytes = usize::try_from(crop.x).ok()?.checked_mul(4)?;
        let row_bytes = crop_stride as usize;
        let y0 = usize::try_from(crop.y).ok()?;
        for row in 0..(crop.height as usize) {
            let start = (y0 + row).checked_mul(src_stride)?.checked_add(x_bytes)?;
            let end = start.checked_add(row_bytes)?;
            cropped.extend_from_slice(pixels.get(start..end)?);
        }
        let size = u32::try_from(cropped.len()).ok()?;
        let owned_fd = write_sealed_memfd(&cropped)?;
        return Some((
            crop.width,
            crop.height,
            format,
            SurfaceBufferKind::Shm {
                stride: crop_stride,
                offset: 0,
                size,
            },
            owned_fd,
        ));
    }
    let size = u32::try_from(pixels.len()).ok()?;
    let owned_fd = write_sealed_memfd(&pixels)?;
    Some((
        width,
        height,
        format,
        SurfaceBufferKind::Shm {
            stride,
            offset: 0,
            size,
        },
        owned_fd,
    ))
}

fn composite_shm_surface_tree_to_memfd(
    surface: &WlSurface,
    tree: &[TreeSurfaceBuffer],
    root_entry: &TreeSurfaceBuffer,
) -> Option<(u32, u32, SurfacePixelFormat, SurfaceBufferKind, OwnedFd)> {
    let (root_w, root_h) = with_buffer_contents(&root_entry.buffer, |_, _, data| {
        let w = u32::try_from(data.width).ok()?;
        let h = u32::try_from(data.height).ok()?;
        (w > 0 && h > 0 && w <= MAX_SURFACE_DIMENSION && h <= MAX_SURFACE_DIMENSION)
            .then_some((w, h))
    })
    .ok()
    .flatten()?;
    let root_scale = i64::from(root_entry.scale.max(1));
    let (crop_x, crop_y, out_w, out_h) =
        match clamped_window_geometry_pixels(surface, root_w, root_h, root_entry.scale) {
            Some(crop) => (
                i64::from(crop.x),
                i64::from(crop.y),
                crop.width,
                crop.height,
            ),
            None => (0i64, 0i64, root_w, root_h),
        };
    let dst_stride = out_w.checked_mul(4)?;
    let dst_size_u64 = u64::from(dst_stride).checked_mul(u64::from(out_h))?;
    let dst_size = usize::try_from(dst_size_u64).ok()?;
    if dst_size == 0 || dst_size > MAX_SHM_SNAPSHOT_BYTES || u32::try_from(dst_size).is_err() {
        return None;
    }
    let mut canvas = vec![0u8; dst_size];

    for entry in tree {
        if get_dmabuf(&entry.buffer).is_ok() {
            continue;
        }
        let Some((src_w, src_h, src_stride, src_fmt, src_pixels)) =
            read_shm_buffer_pixels(&entry.buffer)
        else {
            continue;
        };
        let entry_scale = i64::from(entry.scale.max(1));
        let dst_x0 = i64::from(entry.loc_x)
            .saturating_mul(root_scale)
            .saturating_sub(crop_x);
        let dst_y0 = i64::from(entry.loc_y)
            .saturating_mul(root_scale)
            .saturating_sub(crop_y);
        let scaled_w = (i64::from(src_w).saturating_mul(root_scale)) / entry_scale;
        let scaled_h = (i64::from(src_h).saturating_mul(root_scale)) / entry_scale;
        if scaled_w <= 0 || scaled_h <= 0 {
            continue;
        }
        blit_premul_bgra_src_over(
            &mut canvas,
            out_w,
            out_h,
            &src_pixels,
            src_w,
            src_h,
            src_stride,
            src_fmt,
            dst_x0,
            dst_y0,
            scaled_w,
            scaled_h,
            entry_scale,
            root_scale,
        );
    }

    let size = u32::try_from(canvas.len()).ok()?;
    let owned_fd = write_sealed_memfd(&canvas)?;
    Some((
        out_w,
        out_h,
        SurfacePixelFormat::Argb8888,
        SurfaceBufferKind::Shm {
            stride: dst_stride,
            offset: 0,
            size,
        },
        owned_fd,
    ))
}

#[allow(
    clippy::too_many_arguments,
    reason = "2D clipped premultiplied SrcOver blit requires explicit destination, source, and scale bounds"
)]
fn blit_premul_bgra_src_over(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    src: &[u8],
    src_w: u32,
    src_h: u32,
    src_stride: u32,
    src_fmt: SurfacePixelFormat,
    dst_x0: i64,
    dst_y0: i64,
    scaled_w: i64,
    scaled_h: i64,
    src_scale: i64,
    dst_scale: i64,
) {
    let min_x = dst_x0.max(0);
    let min_y = dst_y0.max(0);
    let max_x = dst_x0.saturating_add(scaled_w).min(i64::from(dst_w));
    let max_y = dst_y0.saturating_add(scaled_h).min(i64::from(dst_h));
    if min_x >= max_x || min_y >= max_y {
        return;
    }
    let dst_stride_usize = dst_w as usize * 4;
    let src_stride_usize = src_stride as usize;

    for dy in min_y..max_y {
        let sy = ((dy - dst_y0) * src_scale / dst_scale).clamp(0, i64::from(src_h) - 1) as usize;
        let src_row = sy * src_stride_usize;
        let dst_row = dy as usize * dst_stride_usize;
        for dx in min_x..max_x {
            let sx =
                ((dx - dst_x0) * src_scale / dst_scale).clamp(0, i64::from(src_w) - 1) as usize;
            let s_off = src_row + sx * 4;
            let d_off = dst_row + dx as usize * 4;
            if s_off + 4 > src.len() || d_off + 4 > dst.len() {
                continue;
            }
            let sp = pixel_to_premul_bgra(
                [src[s_off], src[s_off + 1], src[s_off + 2], src[s_off + 3]],
                src_fmt,
            );
            let out = blend_premul_src_over(
                sp,
                [dst[d_off], dst[d_off + 1], dst[d_off + 2], dst[d_off + 3]],
            );
            dst[d_off..d_off + 4].copy_from_slice(&out);
        }
    }
}

fn pixel_to_premul_bgra(src: [u8; 4], fmt: SurfacePixelFormat) -> [u8; 4] {
    match fmt {
        SurfacePixelFormat::Argb8888 => src,
        SurfacePixelFormat::Xrgb8888 => [src[0], src[1], src[2], 0xFF],
        SurfacePixelFormat::Abgr8888 => [src[2], src[1], src[0], src[3]],
        SurfacePixelFormat::Xbgr8888 => [src[2], src[1], src[0], 0xFF],
    }
}

fn blend_premul_src_over(src: [u8; 4], dst: [u8; 4]) -> [u8; 4] {
    let sa = src[3];
    if sa == 0xFF {
        return src;
    }
    if sa == 0x00 {
        return dst;
    }
    let inv_a = 255u16 - u16::from(sa);
    let blend = |s: u8, d: u8| -> u8 {
        let val = u16::from(s) + (u16::from(d) * inv_a + 127) / 255;
        val.min(255) as u8
    };
    [
        blend(src[0], dst[0]),
        blend(src[1], dst[1]),
        blend(src[2], dst[2]),
        blend(src[3], dst[3]),
    ]
}

fn map_shm_format_to_pixel_format(format: wl_shm::Format) -> Option<SurfacePixelFormat> {
    match format {
        wl_shm::Format::Argb8888 => Some(SurfacePixelFormat::Argb8888),
        wl_shm::Format::Xrgb8888 => Some(SurfacePixelFormat::Xrgb8888),
        wl_shm::Format::Abgr8888 => Some(SurfacePixelFormat::Abgr8888),
        wl_shm::Format::Xbgr8888 => Some(SurfacePixelFormat::Xbgr8888),
        _ => None,
    }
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
