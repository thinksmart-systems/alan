//! Continuity motion for Alan.app.
//!
//! Compositor-only (`transform` + `opacity`) entrance motion following
//! cubic-bezier(.32,.72,0,1) and lightly damped springs. Every helper honors
//! macOS Reduce Motion by collapsing to a short fade. The app emits no sounds
//! or haptics.

use nsh_core::TransformKind;
use nsh_core::prelude::*;

/// Unified continuity easing from the animation guidelines.
pub const CONTINUITY_EASE: Easing = Easing::Bezier(0.32, 0.72, 0.0, 1.0);
pub const PALETTE_MS: f32 = 110.0;
pub const CARD_MS: f32 = 210.0;
pub const EXPAND_MS: f32 = 190.0;
pub const MESSAGE_MS: f32 = 160.0;
pub const REDUCED_FADE_MS: f32 = 150.0;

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
