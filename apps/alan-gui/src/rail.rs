//! Sidebar: what needs you, your sessions, and what can be attached.
//! Lists stay short; evidence paths live one level down.

use nsh_core::TransformKind;
use nsh_core::prelude::*;

use crate::components::{
    Tone, badge, body, button, caption, column, ink, kbd, list_row, path, row, section, small,
    status, sunken,
};
use crate::discovery::Candidate;
use crate::model::{ProcessNode, Role};
use crate::state::{Attention, Instance, Store, preview};
use crate::tactile::{CONTINUITY_EASE, Click, play};

pub fn render(store: Store) -> View {
    column()
        .w(px(264.0))
        .flex_shrink(0.0)
        .gap(px(18.0))
        .px(px(12.0))
        .pt(px(14.0))
        .pb(px(12.0))
        .bg(ink::sidebar())
        .border_r_1()
        .border_color(ink::line())
        .child(
            view()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .px(px(10.0))
                .h(px(32.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(ink::line())
                .bg(ink::well())
                .shadow(sunken())
                .cursor_pointer()
                .hover(|s| s.border_color(ink::line_strong()))
                .on_press(move || store.palette_open.update(|open| *open = !*open))
                .child(small("Commands & sessions…"))
                .child(view().flex_1())
                .child(kbd("⌘K")),
        )
        .child(needs_you(store))
        .child(sessions(store))
        .child(view().flex_1())
        .child(available(store))
        .child(settings_trigger(store))
}

fn settings_trigger(store: Store) -> View {
    view()
        .pt(px(8.0))
        .border_t_1()
        .border_color(ink::line())
        .child(
            list_row(
                || false,
                move || {
                    store.toast.set(Some((
                        "Settings & Extensions Hub arrives in Milestone 3 (⌘,)".into(),
                        true,
                    )));
                },
            )
            .flex_row()
            .items_center()
            .child(small("Settings & Extensions"))
            .child(view().flex_1())
            .child(kbd("⌘,")),
        )
}

fn needs_you(store: Store) -> View {
    view().child(when(
        move || !store.attention().is_empty(),
        move || {
            column()
                .gap(px(4.0))
                .child(
                    row()
                        .px(px(6.0))
                        .child(section("Needs you"))
                        .child(badge(move || store.attention().len().to_string())),
                )
                .child(each(
                    move || store.attention(),
                    |a: &Attention| format!("{}/{}", a.key, a.request.id),
                    move |a, _| {
                        let a = a.get();
                        let key = a.key.clone();
                        list_row(|| false, move || store.focus.set(Some(key.clone())))
                            .bg(ink::klein_wash())
                            .child(
                                body(preview(&a.request.title, 30))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(ink::klein()),
                            )
                            .child(caption(a.instance_label.clone()))
                    },
                ))
        },
    ))
}

fn last_line(instance: &Instance) -> String {
    instance
        .snap
        .messages
        .iter()
        .rev()
        .find(|m| m.role == Role::Assistant)
        .or_else(|| instance.snap.messages.last())
        .map(|m| preview(&m.text, 34))
        .unwrap_or_else(|| "No messages yet".into())
}

fn sessions(store: Store) -> View {
    column()
        .gap(px(4.0))
        .child(
            row()
                .px(px(6.0))
                .child(section("Sessions"))
                .child(view().flex_1())
                .child(button("+ Open", Tone::Quiet, move || store.pick_project())),
        )
        .child(when(
            move || store.instances.with(Vec::is_empty),
            || {
                view()
                    .px(px(6.0))
                    .child(small("Open a project or attach below."))
            },
        ))
        .child(each(
            move || store.instances.get(),
            |i: &Instance| i.key().to_string(),
            move |item, index| {
                let key = item.get().key().to_string();
                let select_key = key.clone();
                let bar_key = key.clone();
                let tree_key = key.clone();
                let tree_open_key = key.clone();
                let tree_focus_key = key.clone();
                let initial_selected =
                    store.focus.get_untracked().as_deref() == Some(bar_key.as_str());
                let bar_progress = animated_value(if initial_selected { 1.0 } else { 0.0 });
                let bar_scale = bar_progress.interpolate(&[0.0, 1.0], &[0.55, 1.0]);
                effect(move || {
                    let active = store.focus.get().as_deref() == Some(bar_key.as_str());
                    let target = if active { 1.0 } else { 0.0 };
                    let ms = if reduce_motion() { 0.0 } else { 140.0 };
                    drop(bar_progress.timing(target, ms, CONTINUITY_EASE));
                });
                let indicator = view()
                    .w(px(3.0))
                    .h(px(30.0))
                    .rounded(px(2.0))
                    .bg(ink::klein())
                    .bind_opacity(&bar_progress)
                    .bind_transform(TransformKind::Scale, &bar_scale);
                column()
                    .gap(px(2.0))
                    .child(
                        list_row(
                            move || store.focus.get().as_deref() == Some(key.as_str()),
                            move || store.focus.set(Some(select_key.clone())),
                        )
                        .child(
                            row().gap(px(8.0)).items_center().child(indicator).child(
                                column()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .gap(px(2.0))
                                    .child(
                                        row()
                                            .child(
                                                body(move || item.get().label())
                                                    .font_weight(FontWeight::MEDIUM),
                                            )
                                            .child(view().flex_1())
                                            .child(caption(move || {
                                                let n = index.get() + 1;
                                                if n <= 9 {
                                                    format!("⌘{n}")
                                                } else {
                                                    String::new()
                                                }
                                            })),
                                    )
                                    .child(small(move || last_line(&item.get())))
                                    .child(
                                        row()
                                            .child(status(move || item.get().state_text()))
                                            .child(view().flex_1())
                                            .child(when(
                                                move || !item.get().snap.processes.is_empty(),
                                                move || {
                                                    let toggle_key = tree_key.clone();
                                                    let open_key = tree_key.clone();
                                                    view()
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .rounded(px(4.0))
                                                        .cursor_pointer()
                                                        .hover(|s| s.bg(ink::hover()))
                                                        .on_press(move || {
                                                            play(Click::Toggle);
                                                            store.toggle_project_tree(&toggle_key);
                                                        })
                                                        .child(caption(move || {
                                                            let count =
                                                                item.get().snap.processes.len();
                                                            let glyph = if store
                                                                .expanded_projects
                                                                .with(|s| s.contains(&open_key))
                                                            {
                                                                "▾"
                                                            } else {
                                                                "▸"
                                                            };
                                                            format!("{glyph} {count}")
                                                        }))
                                                },
                                            )),
                                    ),
                            ),
                        ),
                    )
                    .child(when(
                        move || store.expanded_projects.with(|s| s.contains(&tree_open_key)),
                        move || {
                            let focus_k = tree_focus_key.clone();
                            column().pl(px(18.0)).gap(px(2.0)).child(each(
                                move || item.get().snap.processes,
                                |p: &ProcessNode| p.pid,
                                move |proc_item, _| {
                                    let p = proc_item.get();
                                    let p_agent = p.agent_path.clone();
                                    let p_check = p.agent_path.clone();
                                    let k = focus_k.clone();
                                    let ck = focus_k.clone();
                                    list_row(
                                        move || {
                                            store.focus.get().as_deref() == Some(ck.as_str())
                                                && store
                                                    .focused()
                                                    .is_some_and(|i| i.agent_path() == p_check)
                                        },
                                        move || store.focus_agent(&k, p_agent.clone()),
                                    )
                                    .child(
                                        row()
                                            .gap(px(6.0))
                                            .child(small(format!("#{}", p.pid)))
                                            .child(caption(p.isolation))
                                            .child(view().flex_1())
                                            .child(caption(p.status)),
                                    )
                                },
                            ))
                        },
                    ))
            },
        ))
}

fn available(store: Store) -> View {
    column()
        .gap(px(4.0))
        .pt(px(10.0))
        .border_t_1()
        .border_color(ink::line())
        .child(
            row()
                .px(px(6.0))
                .child(section("Running in terminals"))
                .child(view().flex_1())
                .child(button("Scan", Tone::Quiet, move || store.scan())),
        )
        .child(when(
            move || store.candidates.with(Vec::is_empty),
            || {
                view()
                    .px(px(6.0))
                    .child(small("Run alan in any terminal, then Scan."))
            },
        ))
        .child(each(
            move || store.candidates.get(),
            |c: &Candidate| c.status.boot_id.clone(),
            move |c, _| {
                let candidate = c.get();
                let attach = candidate.clone();
                list_row(|| false, move || store.attach(attach.clone()))
                    .child(
                        row()
                            .child(body(format!("alan · {}", candidate.short_id())))
                            .child(view().flex_1())
                            .child(
                                text("Attach")
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(ink::klein()),
                            ),
                    )
                    .child(path(format!("pid {}", candidate.status.pid)))
            },
        ))
}
