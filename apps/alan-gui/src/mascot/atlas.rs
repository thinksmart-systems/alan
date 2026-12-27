//! Immutable sprite sheets. NSH clears a changed image source before loading
//! the next one, even for RGBA. Move the sheet behind a clipped view instead.
use std::sync::OnceLock;

use super::core::{self, FRAME_COUNT, Frame, HeroSurface, SPRITE_HEIGHT, SPRITE_WIDTH};
use nsh_core::element::ImageSrc;

// Put the jump first so ears at y=0 never bleed into the preceding pose.
pub(super) const HERO: [Frame; 6] = [
    Frame::DoneJump,
    Frame::Idle1,
    Frame::IdleBlink,
    Frame::BackTurn,
    Frame::Chill1,
    Frame::Chill2,
];

pub(super) fn hero(surface: HeroSurface) -> ImageSrc {
    static PAPER: OnceLock<ImageSrc> = OnceLock::new();
    static KLEIN: OnceLock<ImageSrc> = OnceLock::new();
    let cache = match surface {
        HeroSurface::Paper => &PAPER,
        HeroSurface::KleinBlue => &KLEIN,
    };
    cache
        .get_or_init(|| {
            let Some(sheet) = core::SHEET.as_ref() else {
                return super::hero_image(Frame::Idle1, surface);
            };
            let pixels: Vec<_> = HERO
                .iter()
                .flat_map(|&frame| &sheet.frames[frame as usize])
                .copied()
                .collect();
            core::hero_pixels(sheet, &pixels, surface)
        })
        .clone()
}

// A transparent pixel on every edge isolates the tiles during sampling.
pub(super) const COLS: usize = 6;
pub(super) const ROWS: usize = FRAME_COUNT.div_ceil(COLS);
const WIDTH: usize = COLS * (SPRITE_WIDTH + 2);
const HEIGHT: usize = ROWS * (SPRITE_HEIGHT + 2);

fn status_pixels(sheet: &core::SpriteSheet) -> Vec<u8> {
    let mut rgba = vec![0; WIDTH * HEIGHT * 4];
    for (i, pose) in sheet.frames.iter().enumerate() {
        let left = (i % COLS) * (SPRITE_WIDTH + 2) + 1;
        let top = (i / COLS) * (SPRITE_HEIGHT + 2) + 1;
        for (j, &pixel) in pose.iter().enumerate() {
            if pixel != 0 {
                let x = left + j % SPRITE_WIDTH;
                let y = top + j / SPRITE_WIDTH;
                let start = (y * WIDTH + x) * 4;
                rgba[start..start + 4].fill(255);
            }
        }
    }
    rgba
}

pub(super) fn status() -> ImageSrc {
    static MASK: OnceLock<ImageSrc> = OnceLock::new();
    MASK.get_or_init(|| {
        let Some(sheet) = core::SHEET.as_ref() else {
            return super::silhouette_image(Frame::Idle1);
        };
        ImageSrc::rgba(WIDTH as u32, HEIGHT as u32, status_pixels(sheet))
    })
    .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mask_matches_the_source_with_a_clear_border() {
        let Some(sheet) = core::SHEET.as_ref() else {
            panic!("S2 sheet must decode");
        };
        let pixels = status_pixels(sheet);
        for (i, px) in pixels.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (i % WIDTH, i / WIDTH);
            let tile = y / (SPRITE_HEIGHT + 2) * COLS + x / (SPRITE_WIDTH + 2);
            let (u, v) = (x % (SPRITE_WIDTH + 2), y % (SPRITE_HEIGHT + 2));
            let opaque = tile < FRAME_COUNT
                && (1..=SPRITE_WIDTH).contains(&u)
                && (1..=SPRITE_HEIGHT).contains(&v)
                && sheet.frames[tile][(v - 1) * SPRITE_WIDTH + u - 1] != 0;
            assert_eq!(
                *px,
                [if opaque { 255 } else { 0 }; 4],
                "tile {tile} at {u},{v}"
            );
        }
    }
}
