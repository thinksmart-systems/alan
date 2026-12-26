//! Shared inline Yield triage controls and Mode A Compact Floating Yield Strip.
//!
//! Anchored directly beneath the centered Dynamic Island (`top(px(4.))`,
//! horizontally centered with `PointerEvents::BoxNone` pass-through) so users
//! can inspect, cycle, approve, deny, or answer cross-Host / cross-Namespace
//! Yields in place without switching scope or overlapping the first workspace tile.

use super::{format_yield_counter, format_yield_heading, host_label_for_instance};
use crate::{
    agent_bridge::ids,
    components::*,
    decision,
    model::RequestKind,
    platform_chrome::PlatformChrome,
    shell_controls::respond_current_yield_choice,
    state::{Attention, Store},
};
use nsh_core::TransformKind;
use nsh_core::prelude::*;
use nsh_ui_sdk::{ButtonParts, DisclosureParts, StatusParts, use_part};

const STRIP_MAX_W: f32 = 420.;
const STRIP_MIN_W: f32 = 280.;
const STRIP_MARGIN: f32 = 24.;

fn strip_width(window_width: f32) -> f32 {
    (window_width - STRIP_MARGIN).clamp(STRIP_MIN_W, STRIP_MAX_W)
}

pub(super) enum YieldTriageVariant {
    FloatingStrip {
        dismissed: Signal<Vec<String>>,
        pending: Memo<Vec<String>>,
    },
    DrawerPinned,
}

/// Bind compositor-only enter/exit motion (`opacity`, and `translateY` + `scale`
/// when Reduce Motion is off) onto an anchored Island panel.
pub(super) fn bind_panel_motion(mut panel: View, progress: &AnimatedValue) -> View {
    panel = panel.bind_opacity(progress);
    if !reduce_motion() {
        let ty = progress.interpolate(&[0.0, 1.0], &[-10.0, 0.0]);
        let sc = progress.interpolate(&[0.0, 1.0], &[0.95, 1.0]);
        panel = panel
            .bind_transform(TransformKind::TranslateY, &ty)
            .bind_transform(TransformKind::Scale, &sc);
    }
    panel
}

/// Shared inline Yield triage controls preserving every `nsh-ui-sdk` binding
/// (`YIELD_CURRENT`, `YIELD_PREV`, `YIELD_NEXT`, `YIELD_APPROVE`, `YIELD_DENY`,
/// `YIELD_INSPECT_OPEN`, `YIELD_INSPECT_DETAIL`, `YIELD_JUMP`, and
/// `YIELD_ANSWER_DRAFT` via `decision::answers`).
pub(super) fn render_yield_triage(store: Store, variant: YieldTriageVariant) -> View {
    let yield_current_parts = use_part::<StatusParts>(ids::YIELD_CURRENT);
    let yield_prev_parts = use_part::<ButtonParts>(ids::YIELD_PREV);
    let yield_next_parts = use_part::<ButtonParts>(ids::YIELD_NEXT);
    let yield_approve_parts = use_part::<ButtonParts>(ids::YIELD_APPROVE);
    let yield_deny_parts = use_part::<ButtonParts>(ids::YIELD_DENY);
    let yield_inspect_parts = use_part::<DisclosureParts>(ids::YIELD_INSPECT_OPEN);
    let yield_jump_parts = use_part::<ButtonParts>(ids::YIELD_JUMP);

    let in_drawer = matches!(variant, YieldTriageVariant::DrawerPinned);
    let bound_btn =
        |parts: &Option<ButtonParts>, label: &'static str, tone: Tone, fallback: fn(Store)| {
            if let Some(p) = parts {
                p.bind_trigger_with_presence(button_sized_view(label, tone, BtnSize::Xs))
            } else {
                button_sized(label, tone, BtnSize::Xs, move || fallback(store))
            }
        };
    let prev_btn = bound_btn(&yield_prev_parts, "‹", Tone::Quiet, |s| s.prev_yield());
    let next_btn = bound_btn(&yield_next_parts, "›", Tone::Quiet, |s| s.next_yield());
    let inspect_label = move || {
        if store.yield_inspect_open.get() {
            "Hide"
        } else {
            "Inspect"
        }
    };
    let inspect_btn = if let Some(d) = &yield_inspect_parts {
        d.bind_trigger(
            button_sized_view(inspect_label, Tone::Plain, BtnSize::Xs),
            "Inspect Yield",
        )
    } else {
        button_sized(inspect_label, Tone::Plain, BtnSize::Xs, move || {
            store.yield_inspect_open.update(|v| *v = !*v);
        })
    };
    let jump_btn = bound_btn(&yield_jump_parts, "Jump ↗", Tone::Plain, |s| {
        if let Some((_, _, att)) = s.current_yield() {
            s.jump_to_yield(&att);
        }
    });

    let current_host = computed(move || {
        store
            .current_yield()
            .and_then(|(_, _, att)| host_label_for_instance(store, &att.key))
    });

    let mut heading = row()
        .gap(px(7.))
        .h(px(26.))
        .child(status_dot(7., ink::wait))
        .child(when(
            move || current_host.with(Option::is_some),
            move || {
                tag_toned(
                    move || current_host.get().unwrap_or_default(),
                    ink::accent,
                    ink::accent_wash,
                )
            },
        ))
        .child(
            text(move || {
                store
                    .current_yield()
                    .map(|(_, _, att)| {
                        format_yield_heading(
                            &att.instance_label,
                            &att.agent,
                            &att.request.title,
                            store.yield_inspect_open.get(),
                        )
                    })
                    .unwrap_or_default()
            })
            .text_size(px(ts::BODY))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink::text)
            .flex_1()
            .truncate()
            .min_w(px(0.0)),
        )
        .child(when(
            move || store.attention().len() > 1,
            move || {
                row()
                    .gap(px(2.0))
                    .child(prev_btn.clone())
                    .child(
                        text(move || {
                            store
                                .current_yield()
                                .map(|(idx, len, _)| format_yield_counter(idx, len))
                                .unwrap_or_default()
                        })
                        .font_family(MONO)
                        .tabular_nums()
                        .text_size(px(ts::CAPTION))
                        .text_color(ink::muted),
                    )
                    .child(next_btn.clone())
            },
        ));

    if let YieldTriageVariant::FloatingStrip { dismissed, pending } = variant {
        heading = heading.child(
            row()
                .w(px(24.))
                .h(px(24.))
                .justify_center()
                .rounded(px(R_SM))
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label("Dismiss notification")
                .cursor_pointer()
                .hover(|s| s.bg(ink::hover()))
                .on_press(move || {
                    dismissed.set(pending.get_untracked());
                    store.yield_inspect_open.set(false);
                })
                .child(symbol_sized(
                    include_str!("../../../assets/iconmcp/close.path"),
                    13.,
                    ink::muted,
                )),
        );
    }

    let mut actions = row()
        .gap(px(5.))
        .child(when(
            move || {
                !store.yield_inspect_open.get()
                    && store
                        .current_yield()
                        .is_some_and(|(_, _, a)| a.request.kind == RequestKind::Confirmation)
            },
            move || {
                let decision_btn = |parts: &Option<ButtonParts>,
                                    label: &'static str,
                                    tone: Tone,
                                    want_reject: bool,
                                    fallback: &'static str| {
                    if let Some(p) = parts {
                        p.bind_trigger(button_sized_view(label, tone, BtnSize::Xs))
                    } else {
                        button_sized(label, tone, BtnSize::Xs, move || {
                            respond_current_yield_choice(store, want_reject, fallback);
                        })
                    }
                };
                row()
                    .gap(px(4.0))
                    .child(decision_btn(
                        &yield_approve_parts,
                        "Approve",
                        Tone::Primary,
                        false,
                        "approve",
                    ))
                    .child(decision_btn(
                        &yield_deny_parts,
                        "Deny",
                        Tone::Danger,
                        true,
                        "reject",
                    ))
            },
        ))
        .child(view().flex_1())
        .child(inspect_btn)
        .child(jump_btn);

    if !in_drawer {
        actions = actions.child(kbd(PlatformChrome::current().mod_key("J")));
    }

    let mut bar = column()
        .px(px(12.))
        .pt(px(if in_drawer { 8. } else { 9. }))
        .pb(px(10.))
        .gap(px(6.))
        .child(heading)
        .child(actions);
    if let Some(st) = &yield_current_parts {
        bar = st.bind_status(bar);
    }

    let inspect_max_h = if in_drawer { 180. } else { 360. };
    let inspect_panel = when(
        move || store.yield_inspect_open.get(),
        move || {
            let list = scroll().max_h(px(inspect_max_h)).child(each(
                move || {
                    store
                        .current_yield()
                        .map(|(_, _, att)| vec![att])
                        .unwrap_or_default()
                },
                |att: &Attention| att.identity(),
                move |item: ReadSignal<Attention>, _| {
                    let att = item.get();
                    let mut box_col =
                        column().px(px(12.0)).py(px(10.0)).gap(px(8.0)).child(
                            body(att.request.title.clone()).font_weight(FontWeight::SEMIBOLD),
                        );
                    if let Some(detail) = &att.request.detail {
                        box_col = box_col.child(small(detail.clone()));
                    }
                    if let Some(reason) = &att.request.reason {
                        box_col = box_col.child(caption(format!("Why: {reason}")));
                    }
                    if let Some(cap) = &att.request.capability {
                        box_col = box_col.child(mono(format!("Capability: {cap}")));
                    }
                    column()
                        .child(hairline())
                        .child(box_col.child(decision::answers(store, &att)))
                },
            ));
            let detail_view = if let Some(st) = use_part::<StatusParts>(ids::YIELD_INSPECT_DETAIL) {
                st.bind_status(list)
            } else {
                list
            };
            let container = view().bg(ink::card).child(detail_view);
            if let Some(d) = &yield_inspect_parts {
                d.bind_content(container)
            } else {
                container
            }
        },
    );

    column().gap(px(0.)).child(bar).child(inspect_panel)
}

/// Mode A: Compact floating Yield Strip anchored directly beneath the centered
/// Dynamic Island, with smooth compositor enter & exit motion.
pub(super) fn render_compact_yield_strip(
    store: Store,
    dismissed: Signal<Vec<String>>,
    pending: Memo<Vec<String>>,
    progress: AnimatedValue,
    interactive: Memo<bool>,
) -> View {
    let strip = card()
        .w(move || px(strip_width(store.window_width.get())))
        .rounded(px(11.))
        .overflow_hidden()
        .border_color(ink::line_strong)
        .shadow(floating())
        .pointer_events(move || {
            if interactive.get() {
                PointerEvents::Auto
            } else {
                PointerEvents::None
            }
        })
        .child(render_yield_triage(
            store,
            YieldTriageVariant::FloatingStrip { dismissed, pending },
        ));

    view()
        .absolute()
        .top(px(4.))
        .left(px(0.))
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .pointer_events(PointerEvents::BoxNone)
        .child(bind_panel_motion(strip, &progress))
}

#[cfg(test)]
mod tests {
    use super::strip_width;

    #[test]
    fn strip_width_clamps_cleanly_on_narrow_and_wide_windows() {
        assert_eq!(strip_width(1280.), 420.);
        assert_eq!(strip_width(444.), 420.);
        assert_eq!(strip_width(400.), 376.);
        assert_eq!(strip_width(240.), 280.);
    }
}
