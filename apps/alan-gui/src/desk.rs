//! Surface substrate: Teenage Engineering bead-blasted aluminum (Field Silver)
//! and bead-blasted obsidian (Field Black) with subtle 16px micro-registration
//! dot matrix, generated once per mode (no external images).

use std::sync::OnceLock;

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use crate::components;

const W: u32 = 960;
const H: u32 = 640;

fn generate_grain(base: [u8; 3], dark: bool) -> Vec<u8> {
    let mut seed: u32 = 0x9e37_79b9;
    let mut out = Vec::with_capacity((W * H * 4) as usize);
    for y in 0..H {
        for x in 0..W {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = (seed & 0x3) as i16 - 2;
            let dot = if (x + 2 * y).is_multiple_of(4) && y.is_multiple_of(2) {
                if dark { 1 } else { -1 }
            } else {
                0
            };
            // Precision milled 16px speaker-grille / hardware micro-registration dots.
            let grid_dot = if x % 16 == 8 && y % 16 == 8 {
                if dark { 5 } else { -5 }
            } else {
                0
            };
            let speck = if seed.is_multiple_of(1499) {
                if dark { 4 } else { -6 }
            } else {
                0
            };
            for channel in base {
                let v = i16::from(channel) + noise + dot + grid_dot + speck;
                out.push(v.clamp(0, 255) as u8);
            }
            out.push(0xff);
        }
    }
    out
}

fn grain_light() -> &'static [u8] {
    static PIXELS: OnceLock<Vec<u8>> = OnceLock::new();
    PIXELS.get_or_init(|| generate_grain([0xef, 0xef, 0xef], false))
}

fn grain_dark() -> &'static [u8] {
    static PIXELS: OnceLock<Vec<u8>> = OnceLock::new();
    PIXELS.get_or_init(|| generate_grain([0x17, 0x18, 0x1a], true))
}

/// A full-bleed machined anodized layer behind the workbench panes.
pub fn layer() -> impl IntoElement {
    let bytes = if components::is_dark() {
        grain_dark()
    } else {
        grain_light()
    };
    image(ImageSrc::rgba(W, H, bytes))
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
        for buf in [super::grain_light(), super::grain_dark()] {
            assert_eq!(buf.len(), (super::W * super::H * 4) as usize);
            assert!(buf.chunks(4).all(|p| p[3] == 0xff));
        }
    }
}
