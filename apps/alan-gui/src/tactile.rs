//! Continuity motion for Alan.app.
//!
//! Compositor-only (`transform` + `opacity`) entrance motion following
//! cubic-bezier(.32,.72,0,1) and lightly damped springs. Every helper honors
//! macOS Reduce Motion by collapsing to a short fade. The app emits no sounds
//! or haptics.

use crate::components::{hexa, is_dark};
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

fn drop_layer(x: f32, y: f32, blur: f32, spread: f32, color: u32) -> BoxShadow {
    BoxShadow {
        offset_x: Points(x),
        offset_y: Points(y),
        blur: Points(blur),
        spread: Points(spread),
        color: hexa(color).into(),
        inset: false,
    }
}

pub(crate) fn inset_layer(x: f32, y: f32, blur: f32, spread: f32, color: u32) -> BoxShadow {
    BoxShadow {
        offset_x: Points(x),
        offset_y: Points(y),
        blur: Points(blur),
        spread: Points(spread),
        color: hexa(color).into(),
        inset: true,
    }
}

/// Reactive pointer-transparent shadow overlay so tactile elevation repaints
/// immediately when switching between Light and Dark appearances.
pub(crate) fn overlay(radius: f32, shadows: impl Fn() -> Vec<BoxShadow> + 'static) -> View {
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::None)
        .child(dynamic(move || {
            view()
                .w_full()
                .h_full()
                .rounded(px(radius))
                .shadow(shadows())
                .pointer_events(PointerEvents::None)
        }))
}

/// L1 · Primary action button: subtle top highlight, bottom thickness,
/// contact shadow, and faint Klein ambient lift.
pub fn primary_btn() -> Vec<BoxShadow> {
    if is_dark() {
        vec![
            inset_layer(0.0, 1.0, 0.0, 0.0, 0xffffff24),
            inset_layer(0.0, -1.0, 0.0, 0.0, 0x00000066),
            drop_layer(0.0, 1.0, 2.0, 0.0, 0x00000066),
            drop_layer(0.0, 2.0, 6.0, -1.0, 0x194caf38),
        ]
    } else {
        vec![
            inset_layer(0.0, 1.0, 0.0, 0.0, 0xffffff38),
            inset_layer(0.0, -1.0, 0.0, 0.0, 0x0000002e),
            drop_layer(0.0, 1.0, 2.0, 0.0, 0x0000001a),
            drop_layer(0.0, 2.0, 5.0, -1.0, 0x002fa726),
        ]
    }
}

/// L2 · Secondary button: restrained top highlight, hairline bottom thickness,
/// and 1px contact shadow.
pub fn secondary_btn() -> Vec<BoxShadow> {
    if is_dark() {
        vec![
            inset_layer(0.0, 1.0, 0.0, 0.0, 0xffffff12),
            inset_layer(0.0, -1.0, 0.0, 0.0, 0x00000059),
            drop_layer(0.0, 1.0, 2.0, 0.0, 0x00000066),
        ]
    } else {
        vec![
            inset_layer(0.0, 1.0, 0.0, 0.0, 0xffffffd9),
            inset_layer(0.0, -1.0, 0.0, 0.0, 0x0000000a),
            drop_layer(0.0, 1.0, 2.0, 0.0, 0x0000000f),
        ]
    }
}

/// L3 · Lifted active segment pill inside a recessed segmented well.
pub fn thumb() -> Vec<BoxShadow> {
    if is_dark() {
        vec![
            inset_layer(0.0, 1.0, 0.0, 0.0, 0xffffff14),
            drop_layer(0.0, 1.0, 2.0, 0.0, 0x00000073),
        ]
    } else {
        vec![
            inset_layer(0.0, 1.0, 0.0, 0.0, 0xffffffd9),
            drop_layer(0.0, 1.0, 2.0, 0.0, 0x0000001a),
        ]
    }
}

/// L4 · Recessed well for segmented tracks, dock axis, and inset controls.
pub fn well() -> Vec<BoxShadow> {
    if is_dark() {
        vec![
            inset_layer(0.0, 1.0, 2.0, 0.0, 0x00000073),
            drop_layer(0.0, 1.0, 0.0, 0.0, 0xffffff0d),
        ]
    } else {
        vec![
            inset_layer(0.0, 1.0, 2.0, 0.0, 0x00000012),
            drop_layer(0.0, 1.0, 0.0, 0.0, 0xffffffbf),
        ]
    }
}

/// Floating layers (palette, dialogs, popovers): soft ambient shadow plus a
/// hairline top light rim in Dark Mode for crisp separation on deep ink.
pub fn floating() -> Vec<BoxShadow> {
    if is_dark() {
        vec![
            inset_layer(0.0, 1.0, 0.0, 0.0, 0xffffff0f),
            drop_layer(0.0, 6.0, 18.0, -3.0, 0x00000080),
        ]
    } else {
        vec![drop_layer(0.0, 4.0, 12.0, -3.0, 0x00000019)]
    }
}

/// Composer frame elevation: calm light contact shadow, subtle dark top rim.
pub fn composer() -> Vec<BoxShadow> {
    if is_dark() {
        vec![
            inset_layer(0.0, 1.0, 0.0, 0.0, 0xffffff0d),
            drop_layer(0.0, 1.0, 3.0, 0.0, 0x00000073),
        ]
    } else {
        vec![drop_layer(0.0, 1.0, 2.0, 0.0, 0x1625410b)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::set_dark;

    #[test]
    fn tactile_tokens_cover_light_and_dark_elevation_tiers() {
        set_dark(false);
        assert_eq!(primary_btn().len(), 4);
        assert_eq!(secondary_btn().len(), 3);
        assert_eq!(thumb().len(), 2);
        assert_eq!(well().len(), 2);
        assert_eq!(floating().len(), 1);
        assert!(well()[0].inset);

        set_dark(true);
        assert_eq!(primary_btn().len(), 4);
        assert_eq!(floating().len(), 2);
        assert!(floating()[0].inset);
        assert!(composer()[0].inset);
        set_dark(false);
    }
}
