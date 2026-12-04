//! The desk: warm paper with a fine, deterministic grain, generated once at
//! startup (no image files, no network).

use std::sync::OnceLock;

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

const W: u32 = 960;
const H: u32 = 640;

fn grain() -> &'static [u8] {
    static PIXELS: OnceLock<Vec<u8>> = OnceLock::new();
    PIXELS.get_or_init(|| {
        let base = [0xf5u8, 0xf3, 0xec];
        let mut seed: u32 = 0x9e37_79b9;
        let mut out = Vec::with_capacity((W * H * 4) as usize);
        for y in 0..H {
            for x in 0..W {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let noise = (seed & 0x3) as i16 - 2;
                // A sparse 1-bit dither, like the Finder's desktop pattern.
                let dot = if (x + 2 * y).is_multiple_of(4) && y.is_multiple_of(2) {
                    -2
                } else {
                    0
                };
                let speck = if seed.is_multiple_of(1499) { -9 } else { 0 };
                for (i, channel) in base.iter().enumerate() {
                    let tint = if i == 2 { -1 } else { 0 };
                    let v = i16::from(*channel) + noise + dot + speck + tint;
                    out.push(v.clamp(0, 255) as u8);
                }
                out.push(0xff);
            }
        }
        out
    })
}

/// A full-bleed layer to place behind the desk's windows.
pub fn layer() -> impl IntoElement {
    image(ImageSrc::rgba(W, H, grain()))
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h_full()
        .object_fit(ResizeMode::Cover)
}

#[cfg(test)]
mod tests {
    #[test]
    fn grain_is_deterministic_and_sized() {
        let a = super::grain();
        assert_eq!(a.len(), (super::W * super::H * 4) as usize);
        assert!(a.chunks(4).all(|p| p[3] == 0xff));
    }
}
