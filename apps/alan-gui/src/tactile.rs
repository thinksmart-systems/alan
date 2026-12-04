//! Tactile feedback and continuity motion for Alan.app.
//!
//! Combines vintage Macintosh mechanical click acoustics (synthesized 18ms PCM
//! WAV preloaded in memory), native Force Touch haptics, and compositor-only
//! continuity motion (`transform` + `opacity`) following cubic-bezier(.32,.72,0,1)
//! and critically/lightly damped springs while respecting `reduce_motion()`.

use std::cell::{Cell, RefCell};

use nsh_core::TransformKind;
use nsh_core::prelude::*;

/// Unified continuity easing from the animation guidelines.
pub const CONTINUITY_EASE: Easing = Easing::Bezier(0.32, 0.72, 0.0, 1.0);
/// Default desktop duration scale (~2/3 of mobile baseline, snappier on Mac).
pub const DRAWER_MS: f32 = 220.0;
pub const PALETTE_MS: f32 = 110.0;
pub const CARD_MS: f32 = 210.0;
pub const EXPAND_MS: f32 = 190.0;
pub const MESSAGE_MS: f32 = 160.0;
pub const REDUCED_FADE_MS: f32 = 150.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    Soft,
    Crisp,
    Confirm,
    Toggle,
}

thread_local! {
    static SOUND: RefCell<Option<Sound>> = const { RefCell::new(None) };
    static ENABLED: Cell<bool> = const { Cell::new(true) };
}

/// Preload the synthesized vintage click sound into platform audio memory.
pub fn init(enabled: bool) {
    ENABLED.with(|e| e.set(enabled));
    Owner::detached().run(|| {
        drop(spawn(async move {
            if let Ok(sound) = load_sound(click_wav()).await {
                SOUND.with(|slot| *slot.borrow_mut() = Some(sound));
            }
        }));
    });
}

pub fn set_enabled(enabled: bool) {
    ENABLED.with(|e| e.set(enabled));
}

pub fn is_enabled() -> bool {
    ENABLED.with(Cell::get)
}

/// Fire tactile haptic + optional vintage mechanical click on explicit user input.
pub fn play(kind: Click) {
    let haptic_kind = match kind {
        Click::Confirm => Haptic::Impact(HapticImpact::Light),
        _ => Haptic::Selection,
    };
    haptic(haptic_kind);
    if !is_enabled() {
        return;
    }
    let (volume, rate) = match kind {
        Click::Soft => (0.14, 1.06),
        Click::Crisp => (0.18, 1.00),
        Click::Confirm => (0.22, 0.94),
        Click::Toggle => (0.16, 1.04),
    };
    SOUND.with(|slot| {
        if let Some(sound) = slot.borrow().as_ref() {
            sound.play(volume, rate);
        }
    });
}

/// Spring tuned for crisp desktop physicality without sloppy overshoot.
pub fn spring(response_ms: f32) -> Spring {
    Spring::new(response_ms).damping_ratio(0.84)
}

/// Animate an entering view using compositor-only `opacity` and `transform`.
/// Drops spatial motion and keeps a 150ms fade when Reduce Motion is active.
pub fn reveal(
    mut view: View,
    dx: f32,
    dy: f32,
    from_scale: Option<f32>,
    response_ms: f32,
    use_spring: bool,
) -> View {
    let progress = animated_value(0.0);
    view = view.bind_opacity(&progress);
    let reduced = reduce_motion();
    if !reduced {
        if dx.abs() > f32::EPSILON {
            let x = progress.interpolate(&[0.0, 1.0], &[dx, 0.0]);
            view = view.bind_transform(TransformKind::TranslateX, &x);
        }
        if dy.abs() > f32::EPSILON {
            let y = progress.interpolate(&[0.0, 1.0], &[dy, 0.0]);
            view = view.bind_transform(TransformKind::TranslateY, &y);
        }
        if let Some(scale) = from_scale {
            let s = progress.interpolate(&[0.0, 1.0], &[scale, 1.0]);
            view = view.bind_transform(TransformKind::Scale, &s);
        }
        if use_spring {
            drop(progress.spring(1.0, spring(response_ms)));
        } else {
            drop(progress.timing(1.0, response_ms, CONTINUITY_EASE));
        }
    } else {
        drop(progress.timing(1.0, REDUCED_FADE_MS, Easing::EaseOut));
    }
    view
}

/// Delayed fade-in for interior content after a container has opened ~45%+,
/// preventing double-fade ghosting.
pub fn stagger_content(view: View, delay_ms: f32, duration_ms: f32) -> View {
    let opacity = animated_value(0.0);
    let view = view.bind_opacity(&opacity);
    let delay = if reduce_motion() { 0.0 } else { delay_ms };
    let dur = if reduce_motion() {
        REDUCED_FADE_MS
    } else {
        duration_ms
    };
    if delay <= 0.0 {
        drop(opacity.timing(1.0, dur, CONTINUITY_EASE));
    } else {
        drop(set_timeout(
            std::time::Duration::from_millis(delay as u64),
            move || {
                drop(opacity.timing(1.0, dur, CONTINUITY_EASE));
            },
        ));
    }
    view
}

/// Synthesize an 18ms mono 44.1kHz 16-bit PCM WAV of a crisp vintage
/// Macintosh keycap / mouse-button click (transient tick + damped ABS thock).
pub fn click_wav() -> Vec<u8> {
    const SAMPLE_RATE: u32 = 44_100;
    const SAMPLES: usize = 794; // ~18ms
    let data_bytes = (SAMPLES * 2) as u32;
    let riff_size = 36 + data_bytes;

    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&1u16.to_le_bytes()); // Mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    let mut lcg: u32 = 0x517c_c1b7;
    for i in 0..SAMPLES {
        let t = i as f32 / SAMPLE_RATE as f32;
        let attack = (t / 0.0007).min(1.0);
        let body = (2.0 * std::f32::consts::PI * 1240.0 * t).sin() * (-t * 280.0).exp();
        let tick = (2.0 * std::f32::consts::PI * 3100.0 * t).sin() * (-t * 620.0).exp();
        lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = ((lcg >> 16) as f32 / 32_768.0 - 1.0) * (-t * 950.0).exp();
        let sample = attack * (0.58 * body + 0.30 * tick + 0.12 * noise);
        let pcm = (sample.clamp(-1.0, 1.0) * 18_000.0) as i16;
        wav.extend_from_slice(&pcm.to_le_bytes());
    }
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_wav_is_valid_18ms_mono_pcm() {
        let wav = click_wav();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(wav.len(), 44 + 794 * 2);
        let peak = wav[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| i16::from_le_bytes(c).abs())
            .max()
            .unwrap_or(0);
        assert!(peak > 3_000 && peak <= 18_000, "peak={peak}");
    }
}
