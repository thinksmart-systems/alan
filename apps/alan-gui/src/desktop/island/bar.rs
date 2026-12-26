//! Centered `Alan` Dynamic Island in the 40pt System Bar.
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

const WORDMARK_BUTTON_W: f32 = 57.0;
const WING_SPRING_MS: f32 = 220.0;
const WING_EXIT_MS: f32 = 140.0;

fn amber_fg(d: Desktop) -> Hsla {
    if d.look().klein {
        hex(0xffdb91)
    } else {
        ink::wait()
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

fn attention_glyph(d: Desktop) -> View {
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
                .w(px(12.))
                .h(px(12.))
                .rounded(px(6.))
                .bg(move || amber_fg(d))
                .opacity(0.14),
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
            .bg(move || {
                if d.look().klein {
                    d.on_frame()
                } else {
                    ink::accent()
                }
            })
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
                .stroke_color(d.on_frame())
                .line_cap(nsh_core::canvas::LineCap::Round)
                .line_width(1.8)
                .stroke_svg("M3.4 2.2 V8.8 M7.6 2.2 V8.8")
        })
        .w(px(11.))
        .h(px(11.)),
    )
}

fn wordmark_button(d: Desktop) -> View {
    // alan.path spans 42 pt, with its ink centered at (21, 10.65).
    // Scale only the artwork so the menu target and status wings stay put.
    const MARK_W: f32 = 32.;
    const SCALE: f32 = MARK_W / 42.;
    row()
        .w(px(WORDMARK_BUTTON_W))
        .h(px(26.))
        .flex_shrink_0()
        .justify_center()
        .rounded(px(7.))
        .cursor_pointer()
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label("Alan menu")
        .bg(move || {
            if d.menu.get() == Some("Alan") {
                d.frame_hover()
            } else {
                ink::clear()
            }
        })
        .hover(move |s| s.bg(d.frame_hover()))
        .on_press(move || {
            d.agents_monitor.set(false);
            d.scope_open.set(false);
            d.menu
                .update(|m| *m = (*m != Some("Alan")).then_some("Alan"));
        })
        .child(
            canvas(move || {
                Painter::new()
                    .scale(SCALE, SCALE)
                    .fill_color(d.on_frame())
                    .fill_svg(include_str!("../alan.path"))
            })
            .w(px(MARK_W))
            .h(px(16.)),
        )
}

/// Centered `Alan` Dynamic Island for the 40pt System Bar.
pub(crate) fn bar_island(store: Store) -> View {
    let summary = computed(move || store.instances.with(|list| agents_monitor::summarize(list)));
    let visual = computed(move || classify_island_state(summary.get()));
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

    let pending = agents_monitor::MonitorFilter::NeedsYou;
    let activity = move || {
        if visual.get().is_running_dot() {
            agents_monitor::MonitorFilter::Running
        } else {
            agents_monitor::MonitorFilter::All
        }
    };
    let status_hint = move || {
        hint(move || island_accessible_label(summary.get()))
            .opacity(move || if d.agents_monitor.get() { 0_f32 } else { 1_f32 })
    };
    let selected = move |filter| {
        if d.agents_monitor.get() && d.monitor_filter.get() == filter {
            d.frame_hover()
        } else {
            ink::clear()
        }
    };

    let left_scale = left_anim.interpolate(&[0.0, 1.0], &[0.84, 1.0]);
    let right_scale = right_anim.interpolate(&[0.0, 1.0], &[0.84, 1.0]);

    let left_btn = row()
        .w(move || px(wing_width_for_count(last_left_count.get().max(1))))
        .h(px(26.))
        .gap(px(4.))
        .justify_center()
        .flex_shrink_0()
        .rounded(px(7.))
        .cursor_pointer()
        .bg(move || selected(pending))
        .hover(move |s| s.bg(d.frame_hover()))
        .accessible(move || visual.get().needs_you_count() > 0)
        .role(AccessibilityRole::Button)
        .label(move || format!("Needs you · {}", visual.get().needs_you_count()))
        .tooltip(status_hint())
        .on_press(move || store.toggle_monitor_filter(pending))
        .bind_opacity(&left_anim)
        .bind_transform(TransformKind::Scale, &left_scale)
        .child(attention_glyph(d))
        .child(
            styled(
                move || format_compact_count(last_left_count.get()),
                ts::SMALL,
                17.,
                move || d.on_frame(),
            )
            .font_weight(FontWeight::MEDIUM)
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
        .rounded(px(7.))
        .cursor_pointer()
        .bg(move || selected(activity()))
        .hover(move |s| s.bg(d.frame_hover()))
        .accessible(move || visual.get().right_wing_count() > 0)
        .role(AccessibilityRole::Button)
        .label(move || {
            format!(
                "{} · {}",
                if visual.get().is_running_dot() {
                    "Running"
                } else {
                    "Paused"
                },
                visual.get().right_wing_count()
            )
        })
        .tooltip(status_hint())
        .on_press(move || store.toggle_monitor_filter(activity()))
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
            .font_weight(FontWeight::MEDIUM)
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

    let controls = row()
        .h(px(30.))
        .px(px(3.))
        .gap(px(0.))
        .agent_presence_target(crate::agent_bridge::ids::DESKTOP_ISLAND_DRAWER)
        .child(left_slot)
        .child(wordmark_button(d))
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
        .child(controls)
        .child(
            view()
                .w(move || px(spacers.get().1))
                .h_full()
                .flex_shrink_0()
                .window_drag(true),
        )
}
