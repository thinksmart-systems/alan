use super::{Store, namespace};
use crate::components::*;
use nsh_core::prelude::*;
pub(crate) fn menu(store: Store, name: &'static str) -> View {
    let d = store.desktop;
    let item = move |label: &'static str, detail: &'static str, click: fn(Store)| {
        column()
            .gap(px(2.))
            .px(px(16.))
            .py(px(10.))
            .cursor_pointer()
            .hover(|s| s.bg(ink::accent_wash()))
            .on_press(move || {
                d.menu.set(None);
                click(store);
                d.reveal.update(|n| *n += 1);
            })
            .child(body(label).font_weight(FontWeight::SEMIBOLD))
            .child(caption(detail))
    };

    let list = column()
        .gap(px(0.))
        .w(px(280.))
        .bg(ink::card)
        .border_1()
        .border_color(ink::line_strong)
        .shadow(floating());
    let list = match name {
        "Window" => list
            .left(px(320.))
            .child(item("Previous window", "⌥[", |s| s.step(-1)))
            .child(item("Next window", "⌥]", |s| s.step(1)))
            .child(item("Fit windows", "Reset custom widths", |s| {
                s.desktop.board.update(|b| b.retile())
            }))
            .child(item("Hide window", "Keep in Dock", |s| {
                if let Some(id) = s.desktop.board.with_untracked(|b| b.active) {
                    s.dismiss(id, false)
                }
            }))
            .child(item("Show or restore desktop", "⌘0", |s| {
                s.toggle_desktop()
            })),
        "Help" => list
            .right(px(14.))
            .child(item("Quick Open", "Find windows and actions   ⌘K", |s| {
                s.quick("")
            }))
            .child(item(
                "Context and usage",
                "Inspect this Agent   ⌘I",
                |s| s.toggle_drawer(),
            ))
            .child(item("Session history", "Continue saved work", |s| {
                s.browse_active(namespace::HISTORY)
            })),
        "Alan" => list
            .left(px(80.))
            .child(item("Quick Open", "⌘K", |s| s.quick("")))
            .child(item(
                "Settings",
                "Models, MCP, skills and memory   ⌘,",
                |s| s.open_settings(),
            ))
            .child(item("Appearance", "Cycle theme   ⌘⇧L", |s| {
                s.cycle_theme()
            }))
            .child(item(
                "Check for Updates",
                "Release channel & app updates",
                |s| {
                    s.open_settings_tab(crate::state::SettingsTab::General);
                    s.start_update_check(true);
                },
            )),
        _ => list
            .left(px(160.))
            .child(item("New chat", "Current project   ⌘N", |s| s.new_view()))
            .child(item("Chat without a project", "Temporary   ⇧⌘N", |s| {
                s.new_unbound_view()
            }))
            .child(item("Open project…", "Choose a folder   ⌘O", |s| {
                s.pick_project()
            }))
            .child(item("Delegate", "Read-only background task", |s| {
                s.delegate()
            }))
            .child(item(
                "New instance",
                "Independent Root in this project",
                |s| s.independent(None),
            )),
    };
    view()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .w_full()
        .h_full()
        .child(
            view()
                .absolute()
                .w_full()
                .h_full()
                .on_press(move || d.menu.set(None)),
        )
        .child(list.absolute())
}

fn icon(path: &'static str) -> impl IntoElement {
    canvas(move || {
        Painter::new()
            .stroke_color(hex(0xffffff))
            .line_width(1.4)
            .stroke_svg(path)
    })
    .w(px(14.))
    .h(px(14.))
}
pub(super) fn chevron() -> impl IntoElement {
    icon("M3 5l4 4 4-4")
}

pub(super) fn bar_item(store: Store, name: &'static str) -> View {
    let d = store.desktop;
    let mut control = row()
        .gap(px(6.))
        .cursor_pointer()
        .px(px(6.))
        .h(px(30.))
        .hover(|s| s.bg(hexa(0xffffff20)))
        .on_press(move || {
            if name == "Namespace" {
                store.browse_active("/");
            } else {
                d.menu.update(|m| *m = (*m != Some(name)).then_some(name));
            }
        });
    if name == "New" {
        control = control.child(icon("M7 1v12M1 7h12"));
    }
    control =
        control.child(styled(name, ts::BODY, 19., hex(0xffffff)).font_weight(FontWeight::MEDIUM));
    if name == "Window" {
        control = control.child(chevron());
    }
    control
}

pub(super) fn activity(store: Store) -> View {
    let work = move || {
        store
            .instances
            .with(|list| crate::activity::Work::total(list))
    };
    view().child(when(
        move || {
            let w = work();
            !store.background_attention().is_empty()
                || w.running > 0
                || w.partial
                || (w.waiting > 0 && store.attention().is_empty())
        },
        move || {
            let pending = move || store.background_attention().len();
            view()
                .cursor_pointer()
                .h(px(30.))
                .px(px(8.))
                .justify_center()
                .hover(|s| s.bg(hexa(0xffffff20)))
                .tooltip(super::hint(move || {
                    format!("Pending requests: {} · {}", pending(), work().summary())
                }))
                .on_press(move || {
                    let requests = store.background_attention();
                    match requests.as_slice() {
                        [one] => store.jump_to_yield(one),
                        [] => store.quick(if work().running > 0 { "running" } else { "" }),
                        _ => store.quick("needs you"),
                    }
                })
                .child(
                    styled(
                        move || {
                            let n = pending();
                            let w = work();
                            if n > 0 {
                                format!("◆  {n}")
                            } else if w.running > 0 {
                                format!("●  {}", w.running)
                            } else if w.partial {
                                "…".into()
                            } else {
                                format!("Ⅱ  {}", w.waiting)
                            }
                        },
                        ts::BODY,
                        19.,
                        move || hex(if pending() > 0 { 0xfff1ac } else { 0xffffff }),
                    )
                    .tabular_nums(),
                )
        },
    ))
}

pub(super) fn update_pill(store: Store) -> View {
    view().child(when(
        move || {
            store
                .update
                .with(|st| st.applied_version.is_some() || st.applying || st.notice.is_some())
        },
        move || {
            view()
                .cursor_pointer()
                .h(px(30.))
                .px(px(8.))
                .justify_center()
                .hover(|s| s.bg(hexa(0xffffff20)))
                .tooltip(super::hint(move || store.update_pill_tooltip()))
                .on_press(move || {
                    let (applied, applying, deferred, has_notice) =
                        store.update.with_untracked(|st| {
                            (
                                st.applied_version.is_some(),
                                st.applying,
                                st.is_deferred_update(),
                                st.notice.is_some(),
                            )
                        });
                    if applying {
                        store.open_settings_tab(crate::state::SettingsTab::General);
                    } else if deferred {
                        store.open_update_modal();
                    } else if applied {
                        store.request_update_restart();
                    } else if has_notice && !untracked(|| crate::update::is_globally_idle(store)) {
                        store.open_update_modal();
                    } else {
                        store.open_settings_tab(crate::state::SettingsTab::General);
                    }
                })
                .child(styled(
                    move || {
                        store.update.with(|st| {
                            if let Some(ver) = &st.applied_version {
                                if st.pending_auto_restart {
                                    format!("⏳ Update v{ver} when idle")
                                } else {
                                    format!("↻  Restart v{ver}")
                                }
                            } else if st.applying {
                                "↓  Updating…".into()
                            } else if let Some(n) = &st.notice {
                                if st.is_deferred_update() {
                                    format!("⏳ Update v{} when idle", n.latest_version)
                                } else {
                                    format!("↑  Update v{}", n.latest_version)
                                }
                            } else {
                                String::new()
                            }
                        })
                    },
                    ts::BODY,
                    19.,
                    move || {
                        let ready = store
                            .update
                            .with(|st| st.applied_version.is_some() && !st.pending_auto_restart);
                        hex(if ready { 0x9ef0b8 } else { 0xfff1ac })
                    },
                ))
        },
    ))
}
