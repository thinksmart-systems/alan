//! Routed Shell input dispatch and Wayland buffer export (`DMA-BUF` / sealed `memfd`) for
//! [`super::surface_bridge::SurfaceBridgeServer`].
//!
//! Kept in a sibling module to keep `smithay/surface_bridge.rs` well below the 1,000-line cap.

#![cfg(target_os = "linux")]

use std::io::{Seek, SeekFrom, Write};
use std::os::fd::OwnedFd;

use alan_sysfs::SysCompositorBackend;
use alan_sysfs::WinControlCommand;
use alan_sysfs::surface_bridge::{
    DmaBufPlane, MAX_SURFACE_BRIDGE_FDS, MAX_SURFACE_DIMENSION, RoutedInputEvent,
    SurfaceBufferKind, SurfaceFrameDescriptor, SurfacePixelFormat,
};
use smithay::backend::allocator::{Buffer as AllocatorBuffer, Fourcc};
use smithay::backend::input::{Axis, AxisSource, ButtonState, KeyState};
use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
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
use smithay::wayland::compositor::{SurfaceAttributes, with_states};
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
                // Smithay `wl_keyboard.key` subtracts the XKB 8 offset; reject invalid values < 8.
                if keycode < 8 {
                    tracing::debug!(window_id, keycode, "ignoring routed keycode < 8");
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
                    let _ = keyboard.input::<(), _>(
                        self,
                        Keycode::from(keycode),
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

    fn route_pointer_motion_to_window(&mut self, window_id: &str, x: f64, y: f64, time_ms: u32) {
        if self.is_shell_window(window_id) {
            return;
        }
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
            self.route_pointer_motion_to_window(window_id, 0.0, 0.0, time_ms);
        }
    }
}

fn surface_geometry_loc(surface: &WlSurface) -> Point<i32, Logical> {
    with_states(surface, |states| {
        let mut guard = states.cached_state.get::<SurfaceCachedState>();
        guard.current().geometry.map(|g| g.loc).unwrap_or_default()
    })
}

pub(crate) fn surface_buffer_scale(surface: &WlSurface) -> f32 {
    with_states(surface, |states| {
        let mut guard = states.cached_state.get::<SurfaceAttributes>();
        let scale = guard.current().buffer_scale;
        if scale > 0 { scale as f32 } else { 1.0 }
    })
}

fn committed_wl_buffer(surface: &WlSurface) -> Option<WlBuffer> {
    with_states(surface, |states| {
        states
            .data_map
            .get::<RendererSurfaceStateUserData>()
            .and_then(|mutex| mutex.lock().ok())
            .and_then(|data| data.buffer().map(|buf| (**buf).clone()))
    })
}

pub(crate) fn build_redacted_descriptor(
    window_id: &str,
    seq: u64,
    surface: &WlSurface,
    scale: f32,
) -> Option<SurfaceFrameDescriptor> {
    let wl_buffer = committed_wl_buffer(surface)?;
    let (width, height, format) = if let Ok(dmabuf) = get_dmabuf(&wl_buffer) {
        let fmt = map_fourcc_to_pixel_format(dmabuf.format().code)
            .unwrap_or(SurfacePixelFormat::Xrgb8888);
        (dmabuf.width(), dmabuf.height(), fmt)
    } else {
        with_buffer_contents(&wl_buffer, |_, _, data| {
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
        privacy_redacted: true,
    })
}

pub(crate) fn extract_surface_frame_for_export(
    window_id: &str,
    seq: u64,
    surface: &WlSurface,
    scale: f32,
) -> Option<(SurfaceFrameDescriptor, Vec<OwnedFd>)> {
    let wl_buffer = committed_wl_buffer(surface)?;

    // 1. Prefer zero-copy GPU DMA-BUF export when the client committed a dmabuf.
    if let Ok(dmabuf) = get_dmabuf(&wl_buffer) {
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
            privacy_redacted: false,
        };
        desc.validate().ok()?;
        return Some((desc, fds));
    }

    // 2. Fallback: copy wl_shm buffer pixels into a fresh private sealed memfd so the client's
    //    shared-memory pool is never exposed directly to the Shell.
    let (width, height, pixel_format, buffer_kind, memfd) =
        snapshot_shm_buffer_to_memfd(&wl_buffer)?;
    let desc = SurfaceFrameDescriptor {
        window_id: window_id.to_string(),
        seq,
        width,
        height,
        scale,
        format: pixel_format,
        buffer: buffer_kind,
        privacy_redacted: false,
    };
    desc.validate().ok()?;
    Some((desc, vec![memfd]))
}

#[allow(
    unsafe_code,
    reason = "Smithay with_buffer_contents exposes the wl_shm pool mapping as (*const u8, usize) valid for the closure duration"
)]
fn snapshot_shm_buffer_to_memfd(
    wl_buffer: &WlBuffer,
) -> Option<(u32, u32, SurfacePixelFormat, SurfaceBufferKind, OwnedFd)> {
    let (width, height, stride, format, pixels) =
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
            if byte_len == 0
                || byte_len > MAX_SHM_SNAPSHOT_BYTES
                || u32::try_from(byte_len).is_err()
            {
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
        .flatten()?;

    let memfd = memfd_create(
        "alan-comp-surface-frame",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )
    .ok()?;
    let mut file = std::fs::File::from(memfd);
    file.write_all(&pixels).ok()?;
    file.seek(SeekFrom::Start(0)).ok()?;
    let owned_fd: OwnedFd = file.into();
    let _ = fcntl_add_seals(
        &owned_fd,
        SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL,
    );
    let size = u32::try_from(pixels.len()).ok()?;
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
