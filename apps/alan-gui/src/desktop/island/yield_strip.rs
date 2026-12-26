//! Review starts with a specific request. The notification never submits a choice.
use super::{format_yield_counter, format_yield_heading, host_label_for_instance};
use crate::{
    agent_bridge::ids,
    components::*,
    decision,
    desktop::hint,
    state::{Attention, Store},
};
use nsh_core::TransformKind;
use nsh_core::prelude::*;
use nsh_ui_sdk::{ButtonParts, DisclosureParts, StatusParts, use_part};

const STRIP_MAX_W: f32 = 420.;
const STRIP_MIN_W: f32 = 280.;
fn strip_width(width: f32) -> f32 {
    (width - 24.).clamp(STRIP_MIN_W, STRIP_MAX_W)
}

fn request_source(store: Store, att: &Attention) -> String {
    let name = store.instances.with(|list| {
        list.iter()
            .find(|i| i.key() == att.key)
            .and_then(|i| i.snap.processes.iter().find(|p| p.agent_path == att.agent))
            .map(|p| p.title.trim())
            .filter(|s| {
                !s.is_empty()
                    && !matches!(*s, "Root" | "root" | "Agent" | "Subagent" | "Process")
                    && *s != att.instance_label
            })
            .map(|title| crate::state::preview(title, 32))
    });
    let location = match host_label_for_instance(store, &att.key) {
        Some(host) => format!("{host} · {}", att.instance_label),
        None => att.instance_label.clone(),
    };
    match name {
        Some(title) => format!("{title} · {location}"),
        None => format!("{location} · {}", att.agent),
    }
}

pub(super) fn render_yield_triage(store: Store) -> View {
    let inspect = use_part::<DisclosureParts>(ids::YIELD_INSPECT_OPEN);
    let back = if let Some(d) = &inspect {
        d.bind_trigger(
            button_sized_view("Back", Tone::Quiet, BtnSize::Xs),
            "Back to agents",
        )
    } else {
        button_sized("Back", Tone::Quiet, BtnSize::Xs, move || {
            store.yield_inspect_open.set(false)
        })
    };
    let nav = |id: &'static str, label: &'static str, action: fn(&Store)| {
        if let Some(p) = use_part::<ButtonParts>(id) {
            p.bind_trigger_with_presence(button_sized_view(label, Tone::Quiet, BtnSize::Xs))
        } else {
            button_sized(label, Tone::Quiet, BtnSize::Xs, move || action(&store))
        }
    };
    let prev = nav(ids::YIELD_PREV, "‹", Store::prev_yield);
    let next = nav(ids::YIELD_NEXT, "›", Store::next_yield);
    let jump = nav(ids::YIELD_JUMP, "Jump ↗", |s| {
        if let Some((_, _, a)) = s.current_yield() {
            s.jump_to_yield(&a)
        }
    });
    let header = row()
        .h(px(35.))
        .px(px(6.))
        .gap(px(4.))
        .child(back)
        .child(view().flex_1())
        .child(when(
            move || store.attention().len() > 1,
            move || {
                row()
                    .gap(px(2.))
                    .child(prev.clone())
                    .child(
                        caption(move || {
                            store
                                .current_yield()
                                .map(|(i, n, _)| format_yield_counter(i, n))
                                .unwrap_or_default()
                        })
                        .tabular_nums(),
                    )
                    .child(next.clone())
            },
        ))
        .child(jump);
    let header = if let Some(p) = use_part::<StatusParts>(ids::YIELD_CURRENT) {
        p.bind_status(header)
    } else {
        header
    };
    let detail = scroll().max_h(px(310.)).child(each(
        move || {
            store
                .current_yield()
                .map(|(_, _, a)| a)
                .into_iter()
                .collect::<Vec<_>>()
        },
        |a: &Attention| a.clone(),
        move |item, _| {
            let att = item.get();
            let mut source = request_source(store, &att);
            if !source.ends_with(&att.agent) {
                source = format!("{source} · {}", att.agent);
            }
            let mut content = column()
                .px(px(13.))
                .py(px(12.))
                .gap(px(7.))
                .child(small(source))
                .child(body(att.request.title.clone()).font_weight(FontWeight::MEDIUM));
            if let Some(q) = &att.request.question
                && q.prompt != att.request.title
                && Some(&q.prompt) != att.request.detail.as_ref()
            {
                content = content.child(small(q.prompt.clone()));
            }
            if let Some(detail) = &att.request.detail {
                content = content.child(small(detail.clone()));
            }
            if let Some(reason) = &att.request.reason {
                content = content.child(caption(format!("Why: {reason}")));
            }
            if let Some(cap) = &att.request.capability {
                content = content.child(mono(format!("Capability: {cap}")));
            }
            content.child(decision::answers(store, &att))
        },
    ));
    let detail = if let Some(p) = use_part::<StatusParts>(ids::YIELD_INSPECT_DETAIL) {
        p.bind_status(detail)
    } else {
        detail
    };
    let content = view().child(detail);
    let content = if let Some(d) = inspect {
        d.bind_content(content)
    } else {
        content
    };
    column()
        .gap(px(0.))
        .child(header)
        .child(divider_h())
        .child(content)
}

fn on_preview_idle(
    hovered: Signal<bool>,
    focused: Signal<bool>,
    interactive: Memo<bool>,
    dismiss: impl Fn() + Clone + 'static,
) {
    effect(move || {
        if !hovered.get() && !focused.get() && interactive.get() {
            let deadline = set_timeout(std::time::Duration::from_secs(6), dismiss.clone());
            cleanup(move || deadline.cancel());
        }
    });
}

pub(super) fn render_compact_yield_strip(
    store: Store,
    dismissed: Signal<Vec<String>>,
    current: Memo<Option<Attention>>,
    progress: AnimatedValue,
    interactive: Memo<bool>,
) -> View {
    let strip = card()
        .w(move || px(strip_width(store.window_width.get())))
        .rounded(px(13.))
        .overflow_hidden()
        .border_color(ink::line)
        .shadow(floating())
        .pointer_events(move || {
            if interactive.get() {
                PointerEvents::Auto
            } else {
                PointerEvents::None
            }
        })
        .child(each(
            move || current.get().into_iter().collect::<Vec<_>>(),
            |a: &Attention| a.clone(),
            move |item, _| {
                let a = item.get();
                let title = a.request.title.clone();
                let origin = request_source(store, &a);
                let tip = format_yield_heading(&origin, &a.agent, &title, false);
                let identity = a.identity();
                // One peek per burst. Clearing the preview never changes the requests
                // or their count. A request arriving later gets its own preview.
                let batch_ids: Vec<_> = untracked(|| store.background_attention())
                    .iter()
                    .map(Attention::identity)
                    .collect();
                let hovered = signal(false);
                let focused = signal(false);
                let anchor = element_ref();
                anchor.on_focus_in(move || focused.set(true));
                anchor.on_focus_out(move || focused.set(false));
                on_preview_idle(hovered, focused, interactive, move || {
                    dismissed.update(|hidden| {
                        for id in &batch_ids {
                            if !hidden.contains(id) {
                                hidden.push(id.clone());
                            }
                        }
                    });
                });
                row()
                    .element_ref(&anchor)
                    .on_mouse_enter(move |_: &nsh_core::element::MouseEvent| hovered.set(true))
                    .on_mouse_leave(move |_: &nsh_core::element::MouseEvent| hovered.set(false))
                    .pl(px(14.))
                    .pr(px(6.))
                    .py(px(7.))
                    .gap(px(9.))
                    .child(status_dot(6., ink::wait))
                    .child(
                        column()
                            .gap(px(1.))
                            .flex_1()
                            .min_w(px(0.))
                            .tooltip(hint(tip))
                            .child(
                                small(origin)
                                    .text_color(ink::text)
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate(),
                            )
                            .child(caption(title).truncate()),
                    )
                    .child(button_sized(
                        "Review",
                        Tone::Plain,
                        BtnSize::Xs,
                        move || {
                            if store.background_attention().contains(&a) {
                                store.review_yield(&a);
                                dismissed.update(|hidden| hidden.push(a.identity()));
                            }
                        },
                    ))
                    .child(
                        row()
                            .w(px(24.))
                            .h(px(24.))
                            .rounded(px(R_SM))
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(ink::hover()))
                            .accessible(true)
                            .role(AccessibilityRole::Button)
                            .label("Dismiss notification")
                            .on_press(move || dismissed.update(|ids| ids.push(identity.clone())))
                            .child(symbol_sized(
                                include_str!("../../../assets/iconmcp/close.path"),
                                12.,
                                ink::muted,
                            )),
                    )
            },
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
/// Bind compositor-only enter/exit motion (`opacity`, and `translateY` + `scale`
/// when Reduce Motion is off) onto an anchored Island panel.
pub(super) fn bind_panel_motion(mut panel: View, progress: &AnimatedValue) -> View {
    panel = panel.bind_opacity(progress);
    if !reduce_motion() {
        let ty = progress.interpolate(&[0.0, 1.0], &[-4.0, 0.0]);
        let sc = progress.interpolate(&[0.0, 1.0], &[0.985, 1.0]);
        panel = panel
            .bind_transform(TransformKind::TranslateY, &ty)
            .bind_transform(TransformKind::Scale, &sc);
    }
    panel
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_width_clamps_cleanly_on_narrow_and_wide_windows() {
        assert_eq!(strip_width(1280.), 420.);
        assert_eq!(strip_width(444.), 420.);
        assert_eq!(strip_width(400.), 376.);
        assert_eq!(strip_width(240.), 280.);
    }

    #[test]
    fn preview_requires_six_uninterrupted_idle_seconds() {
        use std::time::{Duration, SystemTime};
        let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
        let _entered = clock.enter();
        let (mut h, (hover, focus, hidden)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let (hover, focus, hidden) = (signal(false), signal(false), signal(false));
            on_preview_idle(hover, focus, computed(|| true), move || hidden.set(true));
            (view(), (hover, focus, hidden))
        });
        h.flush_tasks();
        let start = clock.now();
        for (second, input, active) in [
            (2, hover, true),
            (5, hover, false),
            (7, focus, true),
            (10, focus, false),
        ] {
            clock.advance_to(start + Duration::from_secs(second));
            h.flush_tasks();
            h.with_agent(move |_| {
                assert!(!hidden.get());
                input.set(active);
            });
            h.flush_tasks();
        }
        for second in [15, 16] {
            clock.advance_to(start + Duration::from_secs(second));
            h.flush_tasks();
            h.with_agent(move |_| assert_eq!(hidden.get(), second == 16));
        }
    }
}
