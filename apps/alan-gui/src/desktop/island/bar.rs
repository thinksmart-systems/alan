//! Centered `Alan` Dynamic Island capsule in the 40pt System Bar.
//!
//! Persistent non-remounted layout with symmetric balance spacers so the
//! centered `Alan` wordmark stays locked at exact window midpoint (`0.0px`
//! horizontal drift) across Quiet, Running/Paused, and Needs You states and on
//! every spring frame. Wings are graphic-first (crisp vector glyph + compact
//! tabular numeral, zero verbose labels, zero chevrons) with full wording in
//! tooltips and accessibility labels.

use super::{
    balance_spacers, classify_island_state, format_compact_count, island_accessible_label,
    wing_width_for_count,
};
use crate::{
    components::*,
    desktop::{Desktop, agents_monitor, hint},
    state::Store,
    tactile,
};
use nsh_core::prelude::*;
use nsh_core::{LayoutTransition, TransformKind};
use nsh_ui_sdk::AgentViewExt;

const WORDMARK_W: f32 = 57.0;
const WING_SPRING_MS: f32 = 220.0;
const WING_EXIT_MS: f32 = 140.0;

fn capsule_bg(d: Desktop, expanded: bool) -> Hsla {
    if !expanded {
        ink::clear()
    } else if d.look().klein {
        hexa(0xffffff1a)
    } else {
        ink::card()
    }
}

fn capsule_border(d: Desktop, expanded: bool) -> Hsla {
    if !expanded {
        ink::clear()
    } else if d.look().klein {
        hexa(0xffffff36)
    } else {
        ink::line_strong()
    }
}

fn inner_hover(d: Desktop) -> Hsla {
    if d.look().klein {
        d.frame_hover()
    } else {
        ink::hover()
    }
}

fn inner_active(d: Desktop) -> Hsla {
    if d.look().klein {
        hexa(0xffffff30)
    } else {
        ink::select()
    }
}

fn amber_fg(d: Desktop) -> Hsla {
    if d.look().klein {
        hex(0xffdb91)
    } else {
        ink::wait()
    }
}

fn amber_bg(d: Desktop, open: bool) -> Hsla {
    if open {
        if d.look().klein {
            hexa(0xffdb9133)
        } else if is_dark() {
            hexa(0xf59e0b2e)
        } else {
            hexa(0xd9770622)
        }
    } else {
        ink::clear()
    }
}

fn amber_hover(d: Desktop) -> Hsla {
    if d.look().klein {
        hexa(0xffdb9129)
    } else if is_dark() {
        hexa(0xf59e0b24)
    } else {
        hexa(0xd9770618)
    }
}

fn status_dot_color(d: Desktop, is_running: bool) -> Hsla {
    if is_running {
        if d.look().klein {
            hex(0x6ee7b7)
        } else {
            ink::run()
        }
    } else if d.look().klein {
        hex(0xbfdbfe)
    } else {
        ink::accent()
    }
}

fn animate_wing_value(val: &AnimatedValue, open: bool, reduced: bool) {
    if open {
        if reduced {
            drop(val.timing(1.0, tactile::REDUCED_FADE_MS, Easing::EaseOut));
        } else {
            drop(val.spring(1.0, tactile::spring(WING_SPRING_MS)));
        }
    } else {
        let ms = if reduced {
            tactile::REDUCED_FADE_MS
        } else {
            WING_EXIT_MS
        };
        drop(val.timing(0.0, ms, Easing::EaseOut));
    }
}

fn attention_glyph(d: Desktop, halo_scale: &AnimatedValue, halo_opacity: &AnimatedValue) -> View {
    view()
        .relative()
        .w(px(12.))
        .h(px(12.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .child(
            view()
                .absolute()
                .w(px(11.))
                .h(px(11.))
                .rounded(px(5.5))
                .bg(move || amber_fg(d))
                .bind_opacity(halo_opacity)
                .bind_transform(TransformKind::Scale, halo_scale),
        )
        .child(
            view()
                .w(px(6.))
                .h(px(6.))
                .rounded(px(3.))
                .bg(move || amber_fg(d)),
        )
}

fn equalizer_glyph(
    d: Desktop,
    eq0: &AnimatedValue,
    eq1: &AnimatedValue,
    eq2: &AnimatedValue,
) -> View {
    let bar = |anim: &AnimatedValue| {
        view()
            .w(px(2.))
            .h(px(10.))
            .rounded(px(1.))
            .bg(move || status_dot_color(d, true))
            .bind_transform(TransformKind::ScaleY, anim)
    };
    row()
        .w(px(11.))
        .h(px(11.))
        .gap(px(1.5))
        .justify_center()
        .items_center()
        .flex_shrink_0()
        .child(bar(eq0))
        .child(bar(eq1))
        .child(bar(eq2))
}

fn pause_glyph(d: Desktop) -> View {
    view().flex_shrink_0().child(
        canvas(move || {
            Painter::new()
                .stroke_color(status_dot_color(d, false))
                .line_cap(nsh_core::canvas::LineCap::Round)
                .line_width(1.8)
                .stroke_svg("M3.4 2.2 V8.8 M7.6 2.2 V8.8")
        })
        .w(px(11.))
        .h(px(11.)),
    )
}

fn wordmark_button(d: Desktop, expanded: Memo<bool>) -> View {
    row()
        .w(px(WORDMARK_W))
        .h(px(26.))
        .flex_shrink_0()
        .justify_center()
        .rounded(px(13.))
        .cursor_pointer()
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label("Alan menu")
        .bg(move || {
            if d.menu.get() == Some("Alan") {
                if expanded.get() {
                    inner_active(d)
                } else {
                    d.frame_hover()
                }
            } else {
                ink::clear()
            }
        })
        .hover(move |s| {
            s.bg(if expanded.get() {
                inner_hover(d)
            } else {
                d.frame_hover()
            })
        })
        .on_press(move || {
            d.agents_monitor.set(false);
            d.scope_open.set(false);
            d.menu
                .update(|m| *m = (*m != Some("Alan")).then_some("Alan"));
        })
        .child(
            canvas(move || {
                Painter::new()
                    .fill_color(d.on_frame())
                    .fill_svg(include_str!("../alan.path"))
            })
            .w(px(43.))
            .h(px(22.)),
        )
}

/// Centered `Alan` Dynamic Island for the 40pt System Bar.
pub(crate) fn bar_island(store: Store) -> View {
    let summary = computed(move || store.instances.with(|list| agents_monitor::summarize(list)));
    let visual = computed(move || classify_island_state(summary.get()));
    let expanded = computed(move || visual.get().is_expanded());
    let left_w = computed(move || wing_width_for_count(visual.get().needs_you_count()));
    let right_w = computed(move || wing_width_for_count(visual.get().right_wing_count()));
    let spacers = computed(move || balance_spacers(left_w.get(), right_w.get()));
    let d = store.desktop;

    let initial = visual.get_untracked();
    let last_left_count = signal(initial.needs_you_count());
    let last_right_count = signal(initial.right_wing_count());
    let last_right_running = signal(initial.is_running_dot());

    let island_ref = element_ref();
    let left_anim = animated_value(if initial.needs_you_count() > 0 {
        1.0
    } else {
        0.0
    });
    let right_anim = animated_value(if initial.right_wing_count() > 0 {
        1.0
    } else {
        0.0
    });
    let prev_dims = stored(None::<(f32, f32)>);

    effect(move || {
        let v = visual.get();
        let lc = v.needs_you_count();
        let rc = v.right_wing_count();
        if lc > 0 {
            last_left_count.set(lc);
        }
        if rc > 0 {
            last_right_count.set(rc);
            last_right_running.set(v.is_running_dot());
        }
        let lw = wing_width_for_count(lc);
        let rw = wing_width_for_count(rc);
        let prev = prev_dims.with(|p| *p);
        prev_dims.replace(Some((lw, rw)));

        if let Some((prev_lw, prev_rw)) = prev {
            let reduced = reduce_motion();
            if !reduced
                && ((prev_lw - lw).abs() > f32::EPSILON || (prev_rw - rw).abs() > f32::EPSILON)
            {
                island_ref
                    .animate_layout(LayoutTransition::spring(tactile::spring(WING_SPRING_MS)));
            }
            if (prev_lw > 0.0) != (lw > 0.0) {
                animate_wing_value(&left_anim, lw > 0.0, reduced);
            }
            if (prev_rw > 0.0) != (rw > 0.0) {
                animate_wing_value(&right_anim, rw > 0.0, reduced);
            }
        }
    });

    // Compositor-driven subtle equalizer when running > 0; zero work when idle.
    let eq0 = animated_value(0.55);
    let eq1 = animated_value(1.0);
    let eq2 = animated_value(0.72);
    let eq_loop = Animation::parallel([
        Animation::sequence([
            Animation::timing(&eq0, 1.0, Timing::new(420.0, Easing::EaseInOut)),
            Animation::timing(&eq0, 0.38, Timing::new(420.0, Easing::EaseInOut)),
        ])
        .looped(None),
        Animation::sequence([
            Animation::timing(&eq1, 0.36, Timing::new(360.0, Easing::EaseInOut)),
            Animation::timing(&eq1, 1.0, Timing::new(360.0, Easing::EaseInOut)),
        ])
        .looped(None),
        Animation::sequence([
            Animation::timing(&eq2, 0.96, Timing::new(480.0, Easing::EaseInOut)),
            Animation::timing(&eq2, 0.42, Timing::new(480.0, Easing::EaseInOut)),
        ])
        .looped(None),
    ]);
    let eq_active = stored(false);
    effect(move || {
        let should_run = visual.get().is_running_dot() && !reduce_motion();
        let was_running = eq_active.with(|r| *r);
        if should_run && !was_running {
            eq_active.replace(true);
            eq0.set(0.38);
            eq1.set(1.0);
            eq2.set(0.42);
            drop(eq_loop.start());
        } else if !should_run && was_running {
            eq_active.replace(false);
            eq_loop.stop();
            eq0.set(0.55);
            eq1.set(1.0);
            eq2.set(0.72);
        }
    });

    // Compositor-driven subtle amber halo breath when needs_you > 0; stopped when 0.
    let halo_scale = animated_value(1.0);
    let halo_opacity = animated_value(0.28);
    let halo_loop = Animation::parallel([
        Animation::sequence([
            Animation::timing(&halo_scale, 1.18, Timing::new(900.0, Easing::EaseInOut)),
            Animation::timing(&halo_scale, 0.92, Timing::new(900.0, Easing::EaseInOut)),
        ])
        .looped(None),
        Animation::sequence([
            Animation::timing(&halo_opacity, 0.16, Timing::new(900.0, Easing::EaseInOut)),
            Animation::timing(&halo_opacity, 0.34, Timing::new(900.0, Easing::EaseInOut)),
        ])
        .looped(None),
    ]);
    let halo_active = stored(false);
    effect(move || {
        let should_pulse = visual.get().needs_you_count() > 0 && !reduce_motion();
        let was_pulsing = halo_active.with(|p| *p);
        if should_pulse && !was_pulsing {
            halo_active.replace(true);
            halo_scale.set(0.92);
            halo_opacity.set(0.34);
            drop(halo_loop.start());
        } else if !should_pulse && was_pulsing {
            halo_active.replace(false);
            halo_loop.stop();
            halo_scale.set(1.0);
            halo_opacity.set(0.28);
        }
    });

    let left_scale = left_anim.interpolate(&[0.0, 1.0], &[0.84, 1.0]);
    let right_scale = right_anim.interpolate(&[0.0, 1.0], &[0.84, 1.0]);

    let left_btn = row()
        .w(move || px(wing_width_for_count(last_left_count.get().max(1))))
        .h(px(26.))
        .gap(px(4.))
        .justify_center()
        .flex_shrink_0()
        .rounded(px(13.))
        .cursor_pointer()
        .bg(move || amber_bg(d, d.agents_monitor.get()))
        .hover(move |s| s.bg(amber_hover(d)))
        .accessible(move || visual.get().needs_you_count() > 0)
        .role(AccessibilityRole::Button)
        .label(move || island_accessible_label(summary.get()))
        .tooltip(hint(move || island_accessible_label(summary.get())))
        .on_press(move || store.toggle_agents_monitor())
        .bind_opacity(&left_anim)
        .bind_transform(TransformKind::Scale, &left_scale)
        .child(attention_glyph(d, &halo_scale, &halo_opacity))
        .child(
            styled(
                move || format_compact_count(last_left_count.get()),
                ts::SMALL,
                17.,
                move || amber_fg(d),
            )
            .font_weight(FontWeight::SEMIBOLD)
            .tabular_nums(),
        );

    let left_slot = view()
        .w(move || px(left_w.get()))
        .h(px(26.))
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .overflow_hidden()
        .flex_shrink_0()
        .pointer_events(move || {
            if left_w.get() > 0.0 {
                PointerEvents::Auto
            } else {
                PointerEvents::None
            }
        })
        .child(left_btn);

    let right_glyph = view().flex_shrink_0().child(dynamic(move || {
        if last_right_running.get() {
            equalizer_glyph(d, &eq0, &eq1, &eq2)
        } else {
            pause_glyph(d)
        }
    }));

    let right_btn = row()
        .w(move || px(wing_width_for_count(last_right_count.get().max(1))))
        .h(px(26.))
        .gap(px(4.))
        .justify_center()
        .flex_shrink_0()
        .rounded(px(13.))
        .cursor_pointer()
        .bg(move || {
            if d.agents_monitor.get() {
                inner_active(d)
            } else {
                ink::clear()
            }
        })
        .hover(move |s| s.bg(inner_hover(d)))
        .accessible(move || visual.get().right_wing_count() > 0)
        .role(AccessibilityRole::Button)
        .label(move || island_accessible_label(summary.get()))
        .tooltip(hint(move || island_accessible_label(summary.get())))
        .on_press(move || store.toggle_agents_monitor())
        .bind_opacity(&right_anim)
        .bind_transform(TransformKind::Scale, &right_scale)
        .child(right_glyph)
        .child(
            styled(
                move || format_compact_count(last_right_count.get()),
                ts::SMALL,
                17.,
                move || d.on_frame(),
            )
            .font_weight(FontWeight::SEMIBOLD)
            .tabular_nums(),
        );

    let right_slot = view()
        .w(move || px(right_w.get()))
        .h(px(26.))
        .flex()
        .flex_row()
        .items_center()
        .justify_start()
        .overflow_hidden()
        .flex_shrink_0()
        .pointer_events(move || {
            if right_w.get() > 0.0 {
                PointerEvents::Auto
            } else {
                PointerEvents::None
            }
        })
        .child(right_btn);

    let capsule = row()
        .h(px(30.))
        .px(px(2.))
        .gap(px(0.))
        .rounded(px(15.))
        .border_1()
        .border_color(move || capsule_border(d, expanded.get()))
        .bg(move || capsule_bg(d, expanded.get()))
        .transition_colors()
        .duration(180.0)
        .agent_presence_target(crate::agent_bridge::ids::DESKTOP_ISLAND_DRAWER)
        .child(left_slot)
        .child(wordmark_button(d, expanded))
        .child(right_slot);

    row()
        .gap(px(0.))
        .items_center()
        .flex_shrink_0()
        .h(px(30.))
        .element_ref(&island_ref)
        .child(
            view()
                .w(move || px(spacers.get().0))
                .h_full()
                .flex_shrink_0()
                .window_drag(true),
        )
        .child(capsule)
        .child(
            view()
                .w(move || px(spacers.get().1))
                .h_full()
                .flex_shrink_0()
                .window_drag(true),
        )
}
