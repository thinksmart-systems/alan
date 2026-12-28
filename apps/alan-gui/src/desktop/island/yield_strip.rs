//! Review starts with a specific request.
use super::{format_yield_counter, host_label_for_instance};
use crate::{
    agent_bridge::ids,
    components::*,
    decision,
    state::{Attention, Store},
};
use nsh_core::TransformKind;
use nsh_core::prelude::*;
use nsh_ui_sdk::{ButtonParts, DisclosureParts, StatusParts, use_part};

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
