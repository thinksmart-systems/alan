//! Continuity motion for Alan.app.
//!
//! Compositor-only (`transform` + `opacity`) entrance motion following
//! cubic-bezier(.32,.72,0,1) and lightly damped springs. Every helper honors
//! macOS Reduce Motion by collapsing to a short fade. The app emits no sounds
//! or haptics.

use crate::components::{R_SM, Tone, hex, hexa, ink, is_dark};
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

/// Reactive pointer-transparent shadow overlay with dynamic corner radius.
pub(crate) fn overlay_r(
    radius: impl Fn() -> f32 + 'static,
    shadows: impl Fn() -> Vec<BoxShadow> + 'static,
) -> View {
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::None)
        .child(dynamic(move || {
            view()
                .w_full()
                .h_full()
                .rounded(px(radius()))
                .shadow(shadows())
                .pointer_events(PointerEvents::None)
        }))
}

/// Reactive pointer-transparent shadow overlay so tactile elevation repaints
/// immediately when switching between Light and Dark appearances.
pub(crate) fn overlay(radius: f32, shadows: impl Fn() -> Vec<BoxShadow> + 'static) -> View {
    overlay_r(move || radius, shadows)
}

/// Top stop of the 4-6% vertical micro-gradient for primary buttons.
pub fn primary_grad_from() -> Hsla {
    hex(if is_dark() { 0x285dca } else { 0x1646c5 })
}

/// Bottom stop of the 4-6% vertical micro-gradient for primary buttons.
pub fn primary_grad_to() -> Hsla {
    hex(if is_dark() { 0x1b4fb6 } else { 0x0435ad })
}

/// Top stop of the 4-6% vertical micro-gradient for secondary buttons.
pub fn secondary_grad_from() -> Hsla {
    hex(if is_dark() { 0x232730 } else { 0xffffff })
}

/// Bottom stop of the 4-6% vertical micro-gradient for secondary buttons.
pub fn secondary_grad_to() -> Hsla {
    hex(if is_dark() { 0x1c2028 } else { 0xf4f5f8 })
}

/// Paint only the face of the key. Its hit target and adjacent controls stay put.
pub(crate) fn key_face(radius: f32, primary: bool) -> View {
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::None)
        .child(dynamic(move || {
            let (from, to, shadows) = if primary {
                (primary_grad_from(), primary_grad_to(), primary_btn())
            } else {
                (secondary_grad_from(), secondary_grad_to(), secondary_btn())
            };
            view()
                .w_full()
                .h_full()
                .rounded(px(radius))
                .bg_linear_to_b()
                .gradient_from(from)
                .gradient_to(to)
                .shadow(shadows)
                .group_hover_named("key", |s| {
                    s.bg_gradient_none()
                        .bg(if primary { from } else { ink::well() })
                })
                .group_active_named("key", |s| {
                    s.bg_gradient_none()
                        .bg(if primary { to } else { ink::well() })
                        .shadow(pressed())
                })
                .pointer_events(PointerEvents::None)
        }))
}

pub(crate) fn pressed() -> [BoxShadow; 2] {
    [
        inset_layer(
            0.,
            1.,
            2.,
            0.,
            if is_dark() { 0x00000066 } else { 0x08173638 },
        ),
        inset_layer(0., -1., 0., 0., 0xffffff19),
    ]
}

pub(crate) fn style_button(b: View, tone: Tone) -> View {
    let b = b.focus_visible(|s| s.ring(px(2.)).ring_color(ink::accent).ring_offset(px(2.)));
    match tone {
        Tone::Quiet => b
            .hover(|s| s.bg(ink::hover()).text_color(ink::text()))
            .active(|s| s.bg(ink::select())),
        Tone::Primary | Tone::Plain | Tone::Danger => b
            .relative()
            .group_named("key")
            .child(key_face(R_SM, matches!(tone, Tone::Primary))),
    }
}

/// The thin lower edge and short contact shadow disappear on press.
pub fn primary_btn() -> Vec<BoxShadow> {
    let (rim, edge, contact) = if is_dark() {
        (0xffffff24, 0x00000052, 0x00000055)
    } else {
        (0xffffff36, 0x00124945, 0x001e6e2b)
    };
    vec![
        inset_layer(0., 1., 0., 0., rim),
        inset_layer(0., -1., 0., 0., edge),
        drop_layer(0., 1., 2., 0., contact),
    ]
}

/// L2 · Secondary button: crisp top highlight, hairline bottom thickness,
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
            inset_layer(0.0, 1.0, 0.0, 0.0, 0xfffffff2),
            inset_layer(0.0, -1.0, 0.0, 0.0, 0x00000014),
            drop_layer(0.0, 1.0, 2.0, 0.0, 0x0f172a14),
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
            drop_layer(0.0, 3.0, 9.0, -2.0, 0x0000005c),
        ]
    } else {
        vec![drop_layer(0.0, 3.0, 8.0, -2.0, 0x0b16211f)]
    }
}

/// The writing surface is set into the window, with no exterior halo.
pub fn composer() -> Vec<BoxShadow> {
    let (top, bottom) = if is_dark() {
        (0x00000042, 0xffffff10)
    } else {
        (0x17295214, 0xffffffcc)
    };
    vec![
        inset_layer(0., 1., 2., 0., top),
        inset_layer(0., -1., 0., 0., bottom),
    ]
}

/// Workspace trough perimeter inset shadow tailored for Light, Dark, and Klein.
pub(crate) fn workspace_inset(klein: bool) -> Vec<BoxShadow> {
    let (top_c, ring_c) = if klein {
        (0x00134a30, 0x00134a1a)
    } else if is_dark() {
        (0x00000066, 0x00000044)
    } else {
        (0x0b162124, 0x0b162114)
    };
    vec![
        inset_layer(0.0, 1.0, 3.0, 0.0, top_c),
        inset_layer(0.0, 0.0, 0.0, 1.0, ring_c),
    ]
}

/// Directional horizontal scroll edge-shadow cue for the workspace trough.
pub(crate) fn scroll_edge(klein: bool, offset_x: f32) -> Vec<BoxShadow> {
    let c = match (klein, is_dark()) {
        (true, _) => 0x00134a38,
        (false, true) => 0x00000088,
        (false, false) => 0x0b162133,
    };
    vec![inset_layer(offset_x, 0.0, 12.0, -10.0, c)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::set_dark;

    #[test]
    fn pressing_a_key_removes_lift_and_the_writing_surface_stays_recessed() {
        for dark in [false, true] {
            set_dark(dark);
            for raised in [primary_btn(), secondary_btn(), thumb()] {
                assert!(raised.iter().any(|s| !s.inset && s.offset_y.0 > 0.));
            }
            assert!(pressed().iter().all(|s| s.inset));
            assert!(composer().iter().all(|s| s.inset));
            assert!(well()[0].inset);
            assert!(floating().iter().any(|s| !s.inset));
        }
        set_dark(false);
    }
}
