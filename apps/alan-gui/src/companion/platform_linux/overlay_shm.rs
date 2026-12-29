//! Pure-Rust ARGB8888 (`WL_SHM_FORMAT_ARGB8888`) frame renderer for the Linux click-through
//! Companion presence overlay (`zwlr-layer-shell-v1`).
//!
//! Renders a translucent perimeter border and optional actuation cursor crosshair while keeping
//! the entire desktop interior 100% transparent (`0x00000000`). Compiled cross-platform so unit
//! tests run identically on macOS and Linux.

use super::super::OverlayRenderSpec;

/// Perimeter border width in logical pixels.
pub(super) const OVERLAY_BORDER_PX: u32 = 4;
/// Upper dimension clamp protecting against malicious or corrupt compositor configure events.
pub(super) const MAX_OVERLAY_DIM: u32 = 16_384;
/// Translucent Klein-accent premultiplied ARGB8888 border pixel (`[B, G, R, A]` little-endian).
const BORDER_BGRA: [u8; 4] = [0x83, 0x25, 0x00, 0xC8];
/// Translucent cursor ring highlight pixel (`[B, G, R, A]` little-endian).
const CURSOR_RING_BGRA: [u8; 4] = [0xFF, 0x8C, 0x2A, 0xDC];

/// Rendered premultiplied ARGB8888 framebuffer ready to write into a `memfd` SHM pool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OverlayShmBuffer {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) stride: u32,
    pub(super) pixels: Vec<u8>,
}

/// Render an ARGB8888 frame for `spec` at `(width, height)`.
///
/// Returns `None` when dimensions are zero, exceed [`MAX_OVERLAY_DIM`], or overflow `usize`/`i32`.
/// When `!spec.visible`, `!spec.click_through`, or `spec.suspended_for_secure_input`, returns a
/// completely transparent all-zero frame so stale overlay pixels never linger.
pub(super) fn render_overlay_frame(
    width: u32,
    height: u32,
    spec: &OverlayRenderSpec,
) -> Option<OverlayShmBuffer> {
    if width == 0 || height == 0 || width > MAX_OVERLAY_DIM || height > MAX_OVERLAY_DIM {
        return None;
    }
    let stride = width.checked_mul(4)?;
    let byte_len_u32 = stride.checked_mul(height)?;
    let _byte_len_i32 = i32::try_from(byte_len_u32).ok()?;
    let byte_len = usize::try_from(byte_len_u32).ok()?;
    let mut pixels = vec![0u8; byte_len];

    if !spec.visible || !spec.click_through || spec.suspended_for_secure_input {
        return Some(OverlayShmBuffer {
            width,
            height,
            stride,
            pixels,
        });
    }

    let border = OVERLAY_BORDER_PX.min(width / 2).min(height / 2).max(1);
    for y in 0..height {
        let on_horiz_edge = y < border || y >= height.saturating_sub(border);
        if on_horiz_edge {
            paint_span(&mut pixels, stride, y, 0, width, BORDER_BGRA);
        } else {
            paint_span(&mut pixels, stride, y, 0, border, BORDER_BGRA);
            paint_span(
                &mut pixels,
                stride,
                y,
                width.saturating_sub(border),
                width,
                BORDER_BGRA,
            );
        }
    }

    if let Some((cx, cy)) = spec.cursor_target {
        paint_cursor_ring(&mut pixels, width, height, stride, cx, cy);
    }

    Some(OverlayShmBuffer {
        width,
        height,
        stride,
        pixels,
    })
}

fn paint_span(pixels: &mut [u8], stride: u32, y: u32, x0: u32, x1: u32, bgra: [u8; 4]) {
    let row_off = (y as usize).saturating_mul(stride as usize);
    for x in x0..x1 {
        let off = row_off.saturating_add((x as usize).saturating_mul(4));
        if let Some(dst) = pixels.get_mut(off..off + 4) {
            dst.copy_from_slice(&bgra);
        }
    }
}

fn paint_cursor_ring(pixels: &mut [u8], width: u32, height: u32, stride: u32, cx: i32, cy: i32) {
    let outer_r: i32 = 12;
    let inner_r_sq: i32 = 8 * 8;
    let outer_r_sq: i32 = outer_r * outer_r;
    let min_x = cx.saturating_sub(outer_r).max(0);
    let max_x = cx
        .saturating_add(outer_r)
        .min(i32::try_from(width.saturating_sub(1)).unwrap_or(0));
    let min_y = cy.saturating_sub(outer_r).max(0);
    let max_y = cy
        .saturating_add(outer_r)
        .min(i32::try_from(height.saturating_sub(1)).unwrap_or(0));
    if min_x > max_x || min_y > max_y {
        return;
    }
    for py in min_y..=max_y {
        let dy = py.saturating_sub(cy);
        let row_off = (py as usize).saturating_mul(stride as usize);
        for px in min_x..=max_x {
            let dx = px.saturating_sub(cx);
            let dist_sq = dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
            if (inner_r_sq..=outer_r_sq).contains(&dist_sq) {
                let off = row_off.saturating_add((px as usize).saturating_mul(4));
                if let Some(dst) = pixels.get_mut(off..off + 4) {
                    dst.copy_from_slice(&CURSOR_RING_BGRA);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel_at(buf: &OverlayShmBuffer, x: u32, y: u32) -> [u8; 4] {
        let off = (y as usize) * (buf.stride as usize) + (x as usize) * 4;
        [
            buf.pixels[off],
            buf.pixels[off + 1],
            buf.pixels[off + 2],
            buf.pixels[off + 3],
        ]
    }

    #[test]
    fn rejects_invalid_or_oversized_dimensions() {
        let spec = OverlayRenderSpec {
            visible: true,
            click_through: true,
            ..OverlayRenderSpec::default()
        };
        assert!(render_overlay_frame(0, 100, &spec).is_none());
        assert!(render_overlay_frame(100, 0, &spec).is_none());
        assert!(render_overlay_frame(MAX_OVERLAY_DIM + 1, 100, &spec).is_none());
    }

    #[test]
    fn hidden_or_secure_input_suspended_clears_entire_frame_to_transparent() {
        for spec in [
            OverlayRenderSpec {
                visible: false,
                click_through: true,
                suspended_for_secure_input: false,
                ..OverlayRenderSpec::default()
            },
            OverlayRenderSpec {
                visible: true,
                click_through: true,
                suspended_for_secure_input: true,
                ..OverlayRenderSpec::default()
            },
            OverlayRenderSpec {
                visible: true,
                click_through: false,
                suspended_for_secure_input: false,
                ..OverlayRenderSpec::default()
            },
        ] {
            let buf = render_overlay_frame(64, 48, &spec)
                .unwrap_or_else(|| unreachable!("valid dimensions"));
            assert!(buf.pixels.iter().all(|&b| b == 0));
        }
    }

    #[test]
    fn visible_frame_draws_translucent_border_cursor_ring_and_transparent_interior() {
        let spec = OverlayRenderSpec {
            visible: true,
            click_through: true,
            suspended_for_secure_input: false,
            cursor_target: Some((32, 24)),
            ..OverlayRenderSpec::default()
        };
        let buf =
            render_overlay_frame(64, 48, &spec).unwrap_or_else(|| unreachable!("valid dimensions"));
        assert_eq!(buf.stride, 64 * 4);
        assert_eq!(buf.pixels.len(), 64 * 48 * 4);
        // Perimeter border painted on all 4 edges.
        assert_eq!(pixel_at(&buf, 0, 0), BORDER_BGRA);
        assert_eq!(pixel_at(&buf, 63, 47), BORDER_BGRA);
        assert_eq!(pixel_at(&buf, OVERLAY_BORDER_PX - 1, 20), BORDER_BGRA);
        // Interior outside cursor ring remains 100% transparent.
        assert_eq!(pixel_at(&buf, 10, 10), [0, 0, 0, 0]);
        // Center of cursor ring stays transparent while ring radius (r=10) is painted.
        assert_eq!(pixel_at(&buf, 32, 24), [0, 0, 0, 0]);
        assert_eq!(pixel_at(&buf, 42, 24), CURSOR_RING_BGRA);
    }
}
