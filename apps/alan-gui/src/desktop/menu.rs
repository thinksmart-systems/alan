use super::{Store, Target, instance, layout::Environment, namespace, surface::hint};
use crate::components::*;
use nsh_core::prelude::*;
pub(crate) fn menu(store: Store, name: &'static str) -> View {
    let d = store.desktop;
    let item = move |label: &str, detail: &'static str, click: fn(Store)| {
        row()
            .gap(px(12.))
            .px(px(11.))
            .h(px(31.))
            .cursor_pointer()
            .hover(|s| s.bg(ink::accent_wash()))
            .on_press(move || {
                d.menu.set(None);
                click(store);
                d.reveal.update(|n| *n += 1);
            })
            .child(body(label.to_owned()).flex_1().min_w(px(0.)).truncate())
            .child(small(detail).text_color(ink::muted))
    };
    let env = store.new_environment();
    let bound = env != Environment::Home;
    let project = match &env {
        Environment::Boot(k) => instance(store, k).and_then(|i| i.project_name),
        Environment::Project(_) => Some(super::blank::label(store, &env)),
        Environment::Home => None,
    };
    let new_title = project.map_or_else(|| "New chat".into(), |name| format!("New chat in {name}"));
    let file = matches!(store.active_target(),Some(Target::Namespace(k)) if d.pages.with(|m|m.get(&k).is_some_and(namespace::Page::can_reference)));
    let list = column()
        .gap(px(0.))
        .w(px(252.))
        .p(px(4.))
        .bg(ink::card)
        .border_1()
        .border_color(ink::line_strong)
        .shadow(floating());
    let list = list.left(px(80.));
    let list = match name {
        "Ask" => namespace::reference::destinations(store, list),
        "Window" => list
            .child(item("Previous window", "⌥[", |s| s.step(-1)))
            .child(item("Next window", "⌥]", |s| s.step(1)))
            .child(item("Fit windows", "", |s| {
                s.desktop.board.update(|b| b.retile())
            }))
            .child(item("Hide window", "", |s| {
                if let Some(id) = s.desktop.board.with_untracked(|b| b.active) {
                    s.dismiss(id, false)
                }
            }))
            .child(item("Show or restore desktop", "⌘0", |s| {
                s.toggle_desktop()
            }))
            .child(item("Agents Monitor", "", |s| s.open_agents_monitor())),
        _ => {
            let mut list = list.child(item(&new_title, "⌘N", |s| s.new_view()));
            if bound {
                list = list.child(item("Chat without project", "⇧⌘N", |s| {
                    s.new_unbound_view()
                }));
            }
            if file {
                list = list.child(item("Ask about file or selection", "⌘↩", |s| {
                    s.ask_alan()
                }));
            }
            list.child(item("Open project…", "⌘O", |s| s.pick_project()))
                .child(divider_h())
                .child(item("Quick Open", "⌘K", |s| s.quick("")))
                .child(item("Agents Monitor", "", |s| s.open_agents_monitor()))
                .child(item("Namespace", "⇧⌘B", |s| s.browse_active("/")))
                .child(item("Session history", "", |s| {
                    s.browse_active(namespace::HISTORY)
                }))
                .child(item("Window", "›", |s| {
                    s.desktop.menu.set(Some("Window"))
                }))
                .child(divider_h())
                .child(item("Cycle appearance", "⇧⌘L", |s| s.cycle_theme()))
                .child(item("Welcome to Alan", "", |s| {
                    s.open_tile(Target::Welcome, false)
                }))
                .child(item("Check for Updates", "", |s| {
                    s.open_settings_tab(crate::state::SettingsTab::General);
                    s.start_update_check(true);
                }))
                .child(item("Settings…", "⌘,", |s| s.open_settings()))
        }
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

pub(super) fn selection(store: Store) -> View {
    let file = move || match store.active_target() {
        Some(Target::Namespace(key)) => store.desktop.pages.with(|m| {
            m.get(&key)
                .filter(|p| p.can_reference())
                .map(namespace::Page::selected_lines)
        }),
        _ => None,
    };
    view().child(when(
        move || file().is_some(),
        move || {
            on_key("mod+enter", move |_| store.ask_alan());
            row().child(when(
                move || file().flatten().is_some(),
                move || {
                    row()
                        .gap(px(1.))
                        .child(view().w(px(1.)).h(px(16.)).bg(hexa(0xffffff55)))
                        .child(
                            row()
                                .h(px(30.))
                                .px(px(7.))
                                .gap(px(8.))
                                .cursor_pointer()
                                .hover(|s| s.bg(hexa(0xffffff20)))
                                .tooltip(hint("Add reference to the original draft   ⌘↩"))
                                .on_press(move || store.ask_alan())
                                .child(
                                    styled("Ask Alan", ts::BODY, 18., hex(0xffffff))
                                        .font_weight(FontWeight::MEDIUM),
                                )
                                .child(
                                    styled(
                                        move || file().flatten().unwrap_or_default(),
                                        ts::SMALL,
                                        18.,
                                        hexa(0xffffffce),
                                    )
                                    .tabular_nums(),
                                ),
                        )
                        .child(
                            row()
                                .h(px(30.))
                                .px(px(5.))
                                .cursor_pointer()
                                .hover(|s| s.bg(hexa(0xffffff20)))
                                .on_press(move || {
                                    store
                                        .desktop
                                        .menu
                                        .update(|m| *m = (*m != Some("Ask")).then_some("Ask"))
                                })
                                .child(symbol(
                                    include_str!("../../assets/iconmcp/chevron-down.path"),
                                    || hex(0xffffff),
                                )),
                        )
                },
            ))
        },
    ))
}

pub(super) fn agents_monitor_capsule(store: Store) -> View {
    let summary = move || {
        store
            .instances
            .with(|list| super::agents_monitor::summarize(list))
    };
    view()
        .cursor_pointer()
        .h(px(30.))
        .px(px(8.))
        .justify_center()
        .bg(move || {
            if store.desktop.agents_monitor.get() {
                hexa(0xffffff30)
            } else {
                ink::clear()
            }
        })
        .hover(|s| s.bg(hexa(0xffffff20)))
        .tooltip(super::hint(move || summary().tooltip_text()))
        .on_press(move || store.toggle_agents_monitor())
        .child(
            styled(
                move || {
                    let s = summary();
                    if s.needs_you > 0 {
                        format!("◆  {}", s.needs_you)
                    } else if s.external > 0 {
                        format!("⚡  {}", s.external)
                    } else if s.running > 0 {
                        format!("●  {}", s.running)
                    } else if s.total > 0 {
                        format!("◎  {}", s.total)
                    } else {
                        "Agents".into()
                    }
                },
                ts::BODY,
                19.,
                move || {
                    let s = summary();
                    if s.needs_you > 0 {
                        hex(0xfff1ac)
                    } else if s.external > 0 {
                        hex(0x9ef0b8)
                    } else {
                        hex(0xffffff)
                    }
                },
            )
            .tabular_nums(),
        )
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
