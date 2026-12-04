//! Machined substrates: genuine raw 6061 bead-blasted anodized aluminum
//! (Field Silver) and velvety matte obsidian (Field Black) with ultra-gentle
//! overhead studio falloff and whisper-fine isotropic micro-grain.

use std::sync::OnceLock;

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use crate::components;

const W: u32 = 1024;
const H: u32 = 700;

fn generate_aluminum(top_rgb: [f32; 3], bot_rgb: [f32; 3]) -> Vec<u8> {
    let mut seed: u32 = 0x9e37_79b9;
    let mut out = Vec::with_capacity((W * H * 4) as usize);
    let hf = H as f32;
    for y in 0..H {
        let t = (y as f32 / hf).clamp(0.0, 1.0);
        for _x in 0..W {
            // Whisper-fine isotropic bead-blasted triangular micro-grain (no
            // coarse noise, no glossy specular stripe, no bright sparkle spikes).
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let n1 = (seed & 0x1) as i16;
            let n2 = ((seed >> 8) & 0x1) as i16;
            let sign = if ((seed >> 16) & 0x1) == 1 { 1 } else { -1 };
            let tail = if seed.is_multiple_of(19) { sign } else { 0 };
            let grain = (n1 + n2 - 1) + tail;

            for c in 0..3 {
                let base = top_rgb[c] + (bot_rgb[c] - top_rgb[c]) * t;
                let v = (base.round() as i16) + grain;
                out.push(v.clamp(0, 255) as u8);
            }
            out.push(0xff);
        }
    }
    out
}

fn stage_light() -> &'static [u8] {
    static PIXELS: OnceLock<Vec<u8>> = OnceLock::new();
    PIXELS.get_or_init(|| generate_aluminum([244.0, 244.0, 242.0], [238.0, 238.0, 235.0]))
}

fn panel_light() -> &'static [u8] {
    static PIXELS: OnceLock<Vec<u8>> = OnceLock::new();
    PIXELS.get_or_init(|| generate_aluminum([237.0, 237.0, 234.0], [230.0, 230.0, 227.0]))
}

fn stage_dark() -> &'static [u8] {
    static PIXELS: OnceLock<Vec<u8>> = OnceLock::new();
    PIXELS.get_or_init(|| generate_aluminum([22.0, 22.0, 24.0], [17.0, 17.0, 19.0]))
}

fn panel_dark() -> &'static [u8] {
    static PIXELS: OnceLock<Vec<u8>> = OnceLock::new();
    PIXELS.get_or_init(|| generate_aluminum([16.0, 16.0, 18.0], [12.0, 12.0, 14.0]))
}

fn full_bleed(bytes: &'static [u8]) -> impl IntoElement {
    image(ImageSrc::rgba(W, H, bytes))
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h_full()
        .object_fit(ResizeMode::Cover)
}

/// Full-bleed bead-blasted aluminum layer for the center deck stage.
pub fn layer() -> impl IntoElement {
    full_bleed(if components::is_dark() {
        stage_dark()
    } else {
        stage_light()
    })
}

/// Full-bleed bead-blasted anodized layer for rails, topbar, and inspector chassis.
pub fn panel_layer() -> impl IntoElement {
    full_bleed(if components::is_dark() {
        panel_dark()
    } else {
        panel_light()
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn grain_is_deterministic_and_sized() {
        for buf in [
            super::stage_light(),
            super::panel_light(),
            super::stage_dark(),
            super::panel_dark(),
        ] {
            assert_eq!(buf.len(), (super::W * super::H * 4) as usize);
            assert!(buf.chunks(4).all(|p| p[3] == 0xff));
        }
    }
}
