//! Left rail: Needs You · Attached · Running in terminals.

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::components::{
    Tone, button, column, list_row, muted, row, section_title, source, state_badge,
};
use crate::discovery::Candidate;
use crate::state::{Attention, Instance, Store, preview};

pub fn render(store: Store) -> View {
    column()
        .w(px(250.0))
        .flex_shrink(0.0)
        .p_3()
        .gap(px(14.0))
        .bg(move || theme().sidebar)
        .border_r_1()
        .border_color(move || theme().sidebar_border)
        .child(needs_you(store))
        .child(attached(store))
        .child(available(store))
}

fn needs_you(store: Store) -> View {
    column()
        .gap(px(6.0))
        .child(
            row()
                .child(section_title("Needs you"))
                .child(muted(move || {
                    let n = store.attention().len();
                    if n == 0 { String::new() } else { n.to_string() }
                })),
        )
        .child(when(
            move || store.attention().is_empty(),
            || muted("Nothing is waiting on you."),
        ))
        .child(each(
            move || store.attention(),
            |a: &Attention| format!("{}/{}", a.key, a.request.id),
            move |a, _| {
                let a = a.get();
                let key = a.key.clone();
                list_row(|| false, move || store.focus.set(Some(key.clone())))
                    .child(text(preview(&a.request.title, 34)).text_size(px(13.0)))
                    .child(muted(format!(
                        "{} · {}",
                        a.instance_label, a.request.raw_kind
                    )))
            },
        ))
}

fn attached(store: Store) -> View {
    column()
        .gap(px(6.0))
        .child(section_title("Attached"))
        .child(when(
            move || store.instances.with(Vec::is_empty),
            || muted("No instance attached."),
        ))
        .child(each(
            move || store.instances.get(),
            |i: &Instance| i.key().to_string(),
            move |item, _| {
                let key = item.get().key().to_string();
                let select_key = key.clone();
                list_row(
                    move || store.focus.get().as_deref() == Some(key.as_str()),
                    move || store.focus.set(Some(select_key.clone())),
                )
                .child(text(move || item.get().label()).text_size(px(13.0)))
                .child(state_badge(move || item.get().state_text()))
            },
        ))
}

fn available(store: Store) -> View {
    column()
        .gap(px(6.0))
        .child(
            row()
                .child(view().flex_1().child(section_title("Running in terminals")))
                .child(button("Scan", Tone::Plain, move || store.scan())),
        )
        .child(when(
            move || store.candidates.with(Vec::is_empty),
            || muted("Start alan in any terminal, then Scan. Listing never attaches."),
        ))
        .child(each(
            move || store.candidates.get(),
            |c: &Candidate| c.status.boot_id.clone(),
            move |c, _| {
                let candidate = c.get();
                let attach = candidate.clone();
                list_row(|| false, move || store.attach(attach.clone()))
                    .child(text(format!("alan · {}", candidate.short_id())).text_size(px(13.0)))
                    .child(source(format!(
                        "pid {} · {}",
                        candidate.status.pid,
                        short_dir(&candidate)
                    )))
            },
        ))
}

fn short_dir(candidate: &Candidate) -> String {
    candidate
        .runtime_dir
        .file_name()
        .map(|n| n.to_string_lossy().chars().take(14).collect())
        .unwrap_or_default()
}
