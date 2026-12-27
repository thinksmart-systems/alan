//! Shared S2 sleek pixel rabbit sprite decoder, frame table, and two-gear
//! animation timing core used by both `apps/alan-gui` and `apps/alan-ios`.
//!
//! Embeds the canonical 23-frame `52×52` 8-color lossless RLE binary
//! (`apps/alan-gui/assets/mascot-s2.bin`) once and lazily caches nearest-neighbor
//! upscaled RGBA buffers for crisp True-Pixel hero surfaces and GPU-tinted
//! monochrome silhouettes.

use std::sync::{LazyLock, OnceLock};

use nsh_core::element::ImageSrc;

/// Native pixel dimensions of the canonical S2 sprite grid.
pub const SPRITE_WIDTH: usize = 52;
pub const SPRITE_HEIGHT: usize = 52;
/// Total frames embedded in `mascot-s2.bin`.
pub const FRAME_COUNT: usize = 23;
/// Base clock cadence in milliseconds (~13.3 Hz; matches Gear 2 gallop).
pub const TICK_MS: u64 = 75;

const HERO_SCALE: usize = 4;
const SILHOUETTE_SCALE: usize = 2;
const MAGIC: &[u8; 4] = b"AS2P";
const SPRITE_BYTES: &[u8] = include_bytes!("../assets/mascot-s2.bin");

/// All 23 calibrated frames in exact binary order within `mascot-s2.bin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum Frame {
    Idle1 = 0,
    IdleBlink = 1,
    Think = 2,
    WorkType = 3,
    NeedsWave = 4,
    DoneJump = 5,
    BackTurn = 6,
    Chill1 = 7,
    Chill2 = 8,
    Error1 = 9,
    Error2 = 10,
    Run1 = 11,
    Run2 = 12,
    Run3 = 13,
    Run4 = 14,
    Run5 = 15,
    Run6 = 16,
    Gallop1 = 17,
    Gallop2 = 18,
    Gallop3 = 19,
    Gallop4 = 20,
    Gallop5 = 21,
    Gallop6 = 22,
}

impl Frame {
    /// All 23 frames in canonical index order.
    #[allow(dead_code, reason = "used by sprite validation tests")]
    pub const ALL: [Self; FRAME_COUNT] = [
        Self::Idle1,
        Self::IdleBlink,
        Self::Think,
        Self::WorkType,
        Self::NeedsWave,
        Self::DoneJump,
        Self::BackTurn,
        Self::Chill1,
        Self::Chill2,
        Self::Error1,
        Self::Error2,
        Self::Run1,
        Self::Run2,
        Self::Run3,
        Self::Run4,
        Self::Run5,
        Self::Run6,
        Self::Gallop1,
        Self::Gallop2,
        Self::Gallop3,
        Self::Gallop4,
        Self::Gallop5,
        Self::Gallop6,
    ];

    /// Gear 1: 6-frame bipedal anime run loop.
    pub const RUN_LOOP: [Self; 6] = [
        Self::Run1,
        Self::Run2,
        Self::Run3,
        Self::Run4,
        Self::Run5,
        Self::Run6,
    ];

    /// Gear 2: 6-frame real-rabbit quadruped turbo gallop loop.
    pub const GALLOP_LOOP: [Self; 6] = [
        Self::Gallop1,
        Self::Gallop2,
        Self::Gallop3,
        Self::Gallop4,
        Self::Gallop5,
        Self::Gallop6,
    ];
}

/// High-level mascot mood driving frame selection and animation cadence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MascotMood {
    /// Cool stand with periodic blinks, rare back-glance, and automatic Lo-Fi Chill.
    Idle,
    /// Seated Lo-Fi Chill listening & head-nodding (2f).
    Chill,
    /// Calm 3/4 chin-rest thinking.
    Thinking,
    /// Agile crouched typing (streaming assistant output).
    Typing,
    /// Gear 1: smooth bipedal anime run (single tool / starting host / regular run).
    RunGear1,
    /// Gear 2: explosive real-rabbit quadruped gallop (parallel tools / subagents / burst).
    TurboGallop,
    /// Alert front wave with both ears upright (Needs You / paused).
    NeedsYou,
    /// Celebratory mid-air jump (`^ ^` eyes) on completion or click/tap boop.
    Done,
    /// Droopy ears + dizzy head-scratch (2f) on runtime error or disconnect.
    Error,
}

impl MascotMood {
    /// Whether this mood advances across multiple frames when motion is enabled.
    #[allow(dead_code, reason = "used by desktop animator registration")]
    pub const fn is_animated(self) -> bool {
        matches!(
            self,
            Self::Idle | Self::Chill | Self::RunGear1 | Self::TurboGallop | Self::Error
        )
    }

    /// Single calm pose used when Reduce Motion is enabled.
    pub const fn static_frame(self) -> Frame {
        match self {
            Self::Idle => Frame::Idle1,
            Self::Chill => Frame::Chill1,
            Self::Thinking => Frame::Think,
            Self::Typing => Frame::WorkType,
            Self::RunGear1 => Frame::Run1,
            Self::TurboGallop => Frame::Gallop3,
            Self::NeedsYou => Frame::NeedsWave,
            Self::Done => Frame::DoneJump,
            Self::Error => Frame::Error1,
        }
    }
}

/// Palette rendering variant for hero True-Pixel sprites.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeroSurface {
    /// Neutral light or dark canvas/paper.
    Paper,
    /// Klein Blue `#002fa7` hero pane (lifts scarf/headphones accent for contrast).
    #[allow(dead_code, reason = "used by desktop Welcome Klein hero pane")]
    KleinBlue,
}

pub(super) struct SpriteSheet {
    palette: [[u8; 3]; 8],
    pub(super) frames: Vec<Vec<u8>>,
}

pub(super) static SHEET: LazyLock<Option<SpriteSheet>> =
    LazyLock::new(|| decode_sheet(SPRITE_BYTES));
static PAPER_CACHE: LazyLock<[OnceLock<ImageSrc>; FRAME_COUNT]> =
    LazyLock::new(|| std::array::from_fn(|_| OnceLock::new()));
static KLEIN_CACHE: LazyLock<[OnceLock<ImageSrc>; FRAME_COUNT]> =
    LazyLock::new(|| std::array::from_fn(|_| OnceLock::new()));
static SILHOUETTE_CACHE: LazyLock<[OnceLock<ImageSrc>; FRAME_COUNT]> =
    LazyLock::new(|| std::array::from_fn(|_| OnceLock::new()));

fn decode_sheet(bytes: &[u8]) -> Option<SpriteSheet> {
    if bytes.len() < 10 + 24 || &bytes[0..4] != MAGIC {
        return None;
    }
    let version = bytes[4];
    let width = usize::from(bytes[5]);
    let height = usize::from(bytes[6]);
    let frame_count = usize::from(bytes[7]);
    let palette_count = usize::from(bytes[8]);
    if version != 1
        || width != SPRITE_WIDTH
        || height != SPRITE_HEIGHT
        || frame_count != FRAME_COUNT
        || palette_count != 8
    {
        return None;
    }

    let mut cursor = 10;
    let mut palette = [[0u8; 3]; 8];
    for slot in &mut palette {
        slot[0] = *bytes.get(cursor)?;
        slot[1] = *bytes.get(cursor + 1)?;
        slot[2] = *bytes.get(cursor + 2)?;
        cursor += 3;
    }

    let mut lengths = Vec::with_capacity(frame_count);
    for _ in 0..frame_count {
        let lo = *bytes.get(cursor)?;
        let hi = *bytes.get(cursor + 1)?;
        cursor += 2;
        lengths.push(usize::from(u16::from_le_bytes([lo, hi])));
    }

    let expected_pixels = width * height;
    let mut frames = Vec::with_capacity(frame_count);
    for len in lengths {
        let end = cursor.checked_add(len)?;
        let stream = bytes.get(cursor..end)?;
        cursor = end;
        let mut pixels = Vec::with_capacity(expected_pixels);
        let mut i = 0;
        while i < stream.len() {
            let token = stream[i];
            i += 1;
            let color = token & 0x0f;
            let count = if color == 0x0f {
                let c = usize::from(*stream.get(i)?);
                i += 1;
                c
            } else if color <= 8 {
                usize::from((token >> 4) + 1)
            } else {
                return None;
            };
            let new_len = pixels.len().checked_add(count)?;
            if new_len > expected_pixels {
                return None;
            }
            let fill = if color == 0x0f { 0 } else { color };
            pixels.resize(new_len, fill);
        }
        if pixels.len() != expected_pixels {
            return None;
        }
        frames.push(pixels);
    }

    if cursor != bytes.len() {
        return None;
    }

    Some(SpriteSheet { palette, frames })
}

fn build_nearest_rgba(pixels: &[u8], scale: usize, color_of: impl Fn(u8) -> [u8; 4]) -> ImageSrc {
    let out_w = SPRITE_WIDTH * scale;
    let out_h = pixels.len() / SPRITE_WIDTH * scale;
    let mut rgba = vec![0u8; out_w * out_h * 4];
    for (y, row_src) in pixels.as_chunks::<SPRITE_WIDTH>().0.iter().enumerate() {
        for sy in 0..scale {
            let dst_y = y * scale + sy;
            let row_offset = dst_y * out_w * 4;
            for (x, &idx) in row_src.iter().enumerate() {
                if idx == 0 {
                    continue;
                }
                let px = color_of(idx);
                let x_base = row_offset + x * scale * 4;
                for sx in 0..scale {
                    let off = x_base + sx * 4;
                    rgba[off..off + 4].copy_from_slice(&px);
                }
            }
        }
    }
    ImageSrc::rgba(out_w as u32, out_h as u32, rgba)
}

fn empty_image() -> ImageSrc {
    ImageSrc::rgba(1, 1, vec![0, 0, 0, 0])
}

/// Returns a lazily cached crisp nearest-neighbor True-Pixel [`ImageSrc`] for `frame`.
pub fn hero_image(frame: Frame, surface: HeroSurface) -> ImageSrc {
    let cache = match surface {
        HeroSurface::Paper => &PAPER_CACHE,
        HeroSurface::KleinBlue => &KLEIN_CACHE,
    };
    cache[frame as usize]
        .get_or_init(|| {
            let Some(sheet) = SHEET.as_ref() else {
                return empty_image();
            };
            let pixels = &sheet.frames[frame as usize];
            hero_pixels(sheet, pixels, surface)
        })
        .clone()
}

pub(super) fn hero_pixels(sheet: &SpriteSheet, pixels: &[u8], surface: HeroSurface) -> ImageSrc {
    build_nearest_rgba(pixels, HERO_SCALE, |idx| match (surface, idx) {
        (HeroSurface::KleinBlue, 7) => [0x6a, 0xa0, 0xff, 0xff],
        (HeroSurface::KleinBlue, 8) => [0xd8, 0xe8, 0xff, 0xff],
        (_, 1..=8) => {
            let [r, g, b] = sheet.palette[usize::from(idx - 1)];
            [r, g, b, 0xff]
        }
        _ => [0, 0, 0, 0],
    })
}

/// Returns a lazily cached white-alpha silhouette mask [`ImageSrc`] for GPU `.tint_color(...)`.
pub fn silhouette_image(frame: Frame) -> ImageSrc {
    SILHOUETTE_CACHE[frame as usize]
        .get_or_init(|| {
            let Some(sheet) = SHEET.as_ref() else {
                return empty_image();
            };
            let pixels = &sheet.frames[frame as usize];
            build_nearest_rgba(pixels, SILHOUETTE_SCALE, |idx| {
                if idx == 0 {
                    [0, 0, 0, 0]
                } else {
                    [0xff, 0xff, 0xff, 0xff]
                }
            })
        })
        .clone()
}

/// Deterministic frame selection for any mood and base tick (`TICK_MS = 75ms`).
pub fn frame_for_tick(mood: MascotMood, tick: u64, reduced_motion: bool) -> Frame {
    if reduced_motion {
        return mood.static_frame();
    }
    match mood {
        MascotMood::Idle => {
            if tick >= 180 {
                if ((tick - 180) / 7).is_multiple_of(2) {
                    Frame::Chill1
                } else {
                    Frame::Chill2
                }
            } else if matches!(tick, 36..=37 | 84..=85 | 138..=139) {
                Frame::IdleBlink
            } else if matches!(tick, 104..=118) {
                Frame::BackTurn
            } else {
                Frame::Idle1
            }
        }
        MascotMood::Chill => {
            if (tick / 7).is_multiple_of(2) {
                Frame::Chill1
            } else {
                Frame::Chill2
            }
        }
        MascotMood::Thinking => Frame::Think,
        MascotMood::Typing => Frame::WorkType,
        MascotMood::RunGear1 => {
            // Exact period 9 (every 3 ticks advances 2 frames -> ~112ms/frame), overflow-safe for all u64.
            let idx = (((tick % 9) * 2) / 3) as usize;
            Frame::RUN_LOOP[idx]
        }
        MascotMood::TurboGallop => {
            let idx = tick as usize % Frame::GALLOP_LOOP.len();
            Frame::GALLOP_LOOP[idx]
        }
        MascotMood::NeedsYou => Frame::NeedsWave,
        MascotMood::Done => Frame::DoneJump,
        MascotMood::Error => {
            if (tick / 5).is_multiple_of(2) {
                Frame::Error1
            } else {
                Frame::Error2
            }
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test assertions for sprite decoding and animation timing"
)]
mod tests {
    use super::*;

    #[test]
    fn binary_sheet_decodes_all_23_frames_with_valid_palette_indices() {
        let sheet = decode_sheet(SPRITE_BYTES).expect("embedded mascot-s2.bin must decode");
        assert_eq!(sheet.frames.len(), FRAME_COUNT);
        for (idx, pixels) in sheet.frames.iter().enumerate() {
            assert_eq!(pixels.len(), SPRITE_WIDTH * SPRITE_HEIGHT);
            assert!(
                pixels.iter().all(|&c| c <= 8),
                "frame {idx} contains out-of-range palette index"
            );
            assert!(
                pixels.iter().any(|&c| c != 0),
                "frame {idx} must contain visible non-transparent pixels"
            );
        }
        for frame in Frame::ALL {
            let _paper = hero_image(frame, HeroSurface::Paper);
            let _klein = hero_image(frame, HeroSurface::KleinBlue);
            let _sil = silhouette_image(frame);
        }
    }

    #[test]
    fn frame_selection_cycles_two_gears_transitions_to_chill_and_honors_reduce_motion() {
        let gallop_seq: Vec<Frame> = (0..6)
            .map(|t| frame_for_tick(MascotMood::TurboGallop, t, false))
            .collect();
        assert_eq!(gallop_seq, Frame::GALLOP_LOOP);

        let run_seq: Vec<Frame> = (0..9)
            .map(|t| frame_for_tick(MascotMood::RunGear1, t, false))
            .collect();
        assert_eq!(run_seq[0], Frame::Run1);
        assert_eq!(run_seq[1], Frame::Run1);
        assert!(Frame::RUN_LOOP.iter().all(|f| run_seq.contains(f)));

        assert_eq!(frame_for_tick(MascotMood::Idle, 0, false), Frame::Idle1);
        assert_eq!(
            frame_for_tick(MascotMood::Idle, 36, false),
            Frame::IdleBlink
        );
        assert_eq!(
            frame_for_tick(MascotMood::Idle, 108, false),
            Frame::BackTurn
        );
        assert_eq!(frame_for_tick(MascotMood::Idle, 180, false), Frame::Chill1);
        assert_eq!(frame_for_tick(MascotMood::Idle, 187, false), Frame::Chill2);

        assert_eq!(frame_for_tick(MascotMood::Error, 0, false), Frame::Error1);
        assert_eq!(frame_for_tick(MascotMood::Error, 5, false), Frame::Error2);
        // Large u64 ticks must never overflow multiplication in debug builds.
        let _ = frame_for_tick(MascotMood::RunGear1, u64::MAX, false);
        let _ = frame_for_tick(MascotMood::TurboGallop, u64::MAX, false);

        for mood in [
            MascotMood::Idle,
            MascotMood::Chill,
            MascotMood::Thinking,
            MascotMood::Typing,
            MascotMood::RunGear1,
            MascotMood::TurboGallop,
            MascotMood::NeedsYou,
            MascotMood::Done,
            MascotMood::Error,
        ] {
            for t in [0, 1, 5, 36, 108, 187] {
                assert_eq!(frame_for_tick(mood, t, true), mood.static_frame());
            }
        }
    }
}
