//! `wl_shm` buffer orientation (`wl_surface.set_buffer_transform`), `xdg_surface` window-geometry
//! cropping, subsurface-tree premultiplied `SrcOver` compositing, and sealed private `memfd`
//! export for [`super::surface_bridge::SurfaceBridgeServer`].
//!
//! Kept in a dedicated module so both `surface_bridge.rs` and `surface_bridge_io.rs` stay well
//! below the 1,000-line file cap.

#![cfg(target_os = "linux")]

use std::io::{Seek, SeekFrom, Write};
use std::os::fd::OwnedFd;

use alan_sysfs::WindowRect;
use alan_sysfs::surface_bridge::{
    MAX_SURFACE_DIMENSION, SurfaceBufferKind, SurfacePixelFormat, SurfaceTransform,
};
use smithay::backend::renderer::utils::Buffer as RendererBuffer;
use smithay::reexports::rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::utils::Transform;
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::shm::with_buffer_contents;

/// Maximum `wl_shm` snapshot payload copied into a sealed `memfd` (128 MiB).
const MAX_SHM_SNAPSHOT_BYTES: usize = 128 * 1024 * 1024;

/// Mapped surface node collected in bottom-to-top painter's order across a Wayland surface tree.
pub(crate) struct TreeSurfaceBuffer {
    pub(crate) is_root: bool,
    pub(crate) loc_x: i32,
    pub(crate) loc_y: i32,
    pub(crate) scale: i32,
    pub(crate) transform: SurfaceTransform,
    pub(crate) buffer: RendererBuffer,
}

/// Convert a Smithay [`Transform`] into the surface-bridge wire [`SurfaceTransform`].
pub(crate) const fn map_smithay_transform(transform: Transform) -> SurfaceTransform {
    match transform {
        Transform::Normal => SurfaceTransform::Normal,
        Transform::_90 => SurfaceTransform::Rotate90,
        Transform::_180 => SurfaceTransform::Rotate180,
        Transform::_270 => SurfaceTransform::Rotate270,
        Transform::Flipped => SurfaceTransform::Flipped,
        Transform::Flipped90 => SurfaceTransform::Flipped90,
        Transform::Flipped180 => SurfaceTransform::Flipped180,
        Transform::Flipped270 => SurfaceTransform::Flipped270,
    }
}

/// Map an upright post-transform pixel coordinate `(tx, ty)` back into raw buffer coordinates
/// `(su, sv)` inside a `(raw_w, raw_h)` pixel buffer, inverting `Transform::transform_rect_in`.
pub(crate) const fn untransform_pixel(
    transform: SurfaceTransform,
    tx: u32,
    ty: u32,
    raw_w: u32,
    raw_h: u32,
) -> (u32, u32) {
    match transform {
        SurfaceTransform::Normal => (tx, ty),
        SurfaceTransform::Rotate90 => (ty, raw_h.saturating_sub(1).saturating_sub(tx)),
        SurfaceTransform::Rotate180 => (
            raw_w.saturating_sub(1).saturating_sub(tx),
            raw_h.saturating_sub(1).saturating_sub(ty),
        ),
        SurfaceTransform::Rotate270 => (raw_w.saturating_sub(1).saturating_sub(ty), tx),
        SurfaceTransform::Flipped => (raw_w.saturating_sub(1).saturating_sub(tx), ty),
        SurfaceTransform::Flipped90 => (
            raw_w.saturating_sub(1).saturating_sub(ty),
            raw_h.saturating_sub(1).saturating_sub(tx),
        ),
        SurfaceTransform::Flipped180 => (tx, raw_h.saturating_sub(1).saturating_sub(ty)),
        SurfaceTransform::Flipped270 => (ty, tx),
    }
}

pub(crate) fn map_shm_format_to_pixel_format(format: wl_shm::Format) -> Option<SurfacePixelFormat> {
    match format {
        wl_shm::Format::Argb8888 => Some(SurfacePixelFormat::Argb8888),
        wl_shm::Format::Xrgb8888 => Some(SurfacePixelFormat::Xrgb8888),
        wl_shm::Format::Abgr8888 => Some(SurfacePixelFormat::Abgr8888),
        wl_shm::Format::Xbgr8888 => Some(SurfacePixelFormat::Xbgr8888),
        _ => None,
    }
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

/// Snapshot a single `wl_shm` buffer into an upright, geometry-cropped sealed `memfd`.
pub(crate) fn snapshot_shm_buffer_to_memfd(
    wl_buffer: &WlBuffer,
    transform: SurfaceTransform,
    crop: Option<WindowRect>,
) -> Option<(u32, u32, SurfacePixelFormat, SurfaceBufferKind, OwnedFd)> {
    let (raw_w, raw_h, stride, format, pixels) = read_shm_buffer_pixels(wl_buffer)?;
    if transform.is_normal() && crop.is_none() {
        let size = u32::try_from(pixels.len()).ok()?;
        let owned_fd = write_sealed_memfd(&pixels)?;
        return Some((
            raw_w,
            raw_h,
            format,
            SurfaceBufferKind::Shm {
                stride,
                offset: 0,
                size,
            },
            owned_fd,
        ));
    }

    let (post_w, post_h) = transform.transformed_size(raw_w, raw_h);
    let (cx, cy, out_w, out_h) = match crop {
        Some(c) => (
            u32::try_from(c.x).ok()?,
            u32::try_from(c.y).ok()?,
            c.width,
            c.height,
        ),
        None => (0, 0, post_w, post_h),
    };
    let out_stride = out_w.checked_mul(4)?;
    let out_size_u64 = u64::from(out_stride).checked_mul(u64::from(out_h))?;
    let out_size = usize::try_from(out_size_u64).ok()?;
    if out_size == 0 || out_size > MAX_SHM_SNAPSHOT_BYTES || u32::try_from(out_size).is_err() {
        return None;
    }

    let mut out = Vec::with_capacity(out_size);
    let src_stride = stride as usize;
    if transform.is_normal() {
        let x_bytes = (cx as usize).checked_mul(4)?;
        let row_bytes = out_stride as usize;
        let y0 = cy as usize;
        for row in 0..(out_h as usize) {
            let start = (y0 + row).checked_mul(src_stride)?.checked_add(x_bytes)?;
            let end = start.checked_add(row_bytes)?;
            out.extend_from_slice(pixels.get(start..end)?);
        }
    } else {
        for ry in 0..out_h {
            let ty = cy.saturating_add(ry);
            for rx in 0..out_w {
                let tx = cx.saturating_add(rx);
                let (su, sv) = untransform_pixel(transform, tx, ty, raw_w, raw_h);
                let off = (sv as usize)
                    .checked_mul(src_stride)?
                    .checked_add((su as usize).checked_mul(4)?)?;
                out.extend_from_slice(pixels.get(off..off + 4)?);
            }
        }
    }

    let size = u32::try_from(out.len()).ok()?;
    let owned_fd = write_sealed_memfd(&out)?;
    Some((
        out_w,
        out_h,
        format,
        SurfaceBufferKind::Shm {
            stride: out_stride,
            offset: 0,
            size,
        },
        owned_fd,
    ))
}

/// Composite a multi-surface `wl_shm` tree in bottom-to-top painter's order onto an upright,
/// geometry-aligned `ARGB8888` canvas and seal it into a private `memfd`.
pub(crate) fn composite_shm_surface_tree_to_memfd(
    tree: &[TreeSurfaceBuffer],
    root_entry: &TreeSurfaceBuffer,
    post_root_w: u32,
    post_root_h: u32,
    crop: Option<WindowRect>,
) -> Option<(u32, u32, SurfacePixelFormat, SurfaceBufferKind, OwnedFd)> {
    let root_scale = i64::from(root_entry.scale.max(1));
    let (crop_x, crop_y, out_w, out_h) = match crop {
        Some(c) => (i64::from(c.x), i64::from(c.y), c.width, c.height),
        None => (0i64, 0i64, post_root_w, post_root_h),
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
        let Some((raw_src_w, raw_src_h, src_stride, src_fmt, src_pixels)) =
            read_shm_buffer_pixels(&entry.buffer)
        else {
            continue;
        };
        let (post_src_w, post_src_h) = entry.transform.transformed_size(raw_src_w, raw_src_h);
        let entry_scale = i64::from(entry.scale.max(1));
        let dst_x0 = i64::from(entry.loc_x)
            .saturating_mul(root_scale)
            .saturating_sub(crop_x);
        let dst_y0 = i64::from(entry.loc_y)
            .saturating_mul(root_scale)
            .saturating_sub(crop_y);
        let scaled_w = (i64::from(post_src_w).saturating_mul(root_scale)) / entry_scale;
        let scaled_h = (i64::from(post_src_h).saturating_mul(root_scale)) / entry_scale;
        if scaled_w <= 0 || scaled_h <= 0 {
            continue;
        }
        blit_premul_bgra_src_over(
            &mut canvas,
            out_w,
            out_h,
            &src_pixels,
            raw_src_w,
            raw_src_h,
            src_stride,
            src_fmt,
            entry.transform,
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
    reason = "2D clipped premultiplied SrcOver blit requires explicit destination, source, transform, and scale bounds"
)]
fn blit_premul_bgra_src_over(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    src: &[u8],
    raw_src_w: u32,
    raw_src_h: u32,
    src_stride: u32,
    src_fmt: SurfacePixelFormat,
    src_transform: SurfaceTransform,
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
    let (post_src_w, post_src_h) = src_transform.transformed_size(raw_src_w, raw_src_h);
    let dst_stride_usize = dst_w as usize * 4;
    let src_stride_usize = src_stride as usize;

    for dy in min_y..max_y {
        let ty = ((dy - dst_y0) * src_scale / dst_scale).clamp(0, i64::from(post_src_h) - 1) as u32;
        let dst_row = dy as usize * dst_stride_usize;
        for dx in min_x..max_x {
            let tx =
                ((dx - dst_x0) * src_scale / dst_scale).clamp(0, i64::from(post_src_w) - 1) as u32;
            let (sx, sy) = untransform_pixel(src_transform, tx, ty, raw_src_w, raw_src_h);
            let s_off = (sy as usize) * src_stride_usize + (sx as usize) * 4;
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
