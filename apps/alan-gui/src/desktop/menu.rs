use super::{Store, Target, instance, layout::Environment, namespace, surface::hint};
use crate::{components::*, platform_chrome::PlatformChrome};
use nsh_core::prelude::*;
pub(crate) fn menu(store: Store, name: &'static str) -> View {
    let d = store.desktop;
    let chrome = PlatformChrome::current();
    let item = move |label: &str, detail: String, click: fn(Store)| {
        row()
            .gap(px(12.))
            .px(px(11.))
            .h(px(30.))
            .rounded(px(R_SM))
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
    let list = list.rounded(px(R_MD)).left(move || {
        px(if name == "Ask" {
            monitor_left().0
        } else {
            ((store.window_width.get() - 252.) / 2.).max(0.)
        })
    });
    let list = match name {
        "Ask" => namespace::reference::destinations(store, list),
        "Window" => list
            .child(item("Previous window", chrome.alt_key("["), |s| s.step(-1)))
            .child(item("Next window", chrome.alt_key("]"), |s| s.step(1)))
            .child(item("Fit windows", String::new(), |s| {
                s.desktop.board.update(|b| b.retile())
            }))
            .child(item("Hide window", String::new(), |s| {
                if let Some(id) = s.desktop.board.with_untracked(|b| b.active) {
                    s.dismiss(id, false)
                }
            }))
            .child(item("Show or restore desktop", chrome.mod_key("0"), |s| {
                s.toggle_desktop()
            }))
            .child(item("Agents Monitor", String::new(), |s| {
                s.open_agents_monitor()
            })),
        _ => {
            let mut list = list.child(item(&new_title, chrome.mod_key("N"), |s| s.new_view()));
            if bound {
                list = list.child(item(
                    "Chat without project",
                    chrome.shift_mod_key("N"),
                    |s| s.new_unbound_view(),
                ));
            }
            if file {
                list = list.child(item(
                    "Ask about file or selection",
                    chrome.mod_return().into(),
                    |s| s.ask_alan(),
                ));
            }
            list.child(item("Open project…", chrome.mod_key("O"), |s| {
                s.pick_project()
            }))
            .child(divider_h())
            .child(item("Quick Open", chrome.mod_key("K"), |s| s.quick("")))
            .child(item("Agents Monitor", String::new(), |s| {
                s.open_agents_monitor()
            }))
            .child(item("Namespace", chrome.shift_mod_key("B"), |s| {
                s.browse_active("/")
            }))
            .child(item("Session history", String::new(), |s| {
                s.browse_active(namespace::HISTORY)
            }))
            .child(item("Window", "›".into(), |s| {
                s.desktop.menu.set(Some("Window"))
            }))
            .child(divider_h())
            .child(item("Cycle appearance", chrome.shift_mod_key("L"), |s| {
                s.cycle_theme()
            }))
            .child(item("Welcome to Alan", String::new(), |s| {
                s.open_tile(Target::Welcome, false)
            }))
            .child(item("Check for Updates", String::new(), |s| {
                s.open_settings_tab(crate::state::SettingsTab::General);
                s.start_update_check(true);
            }))
            .child(item("Settings…", chrome.mod_key(","), |s| {
                s.open_settings()
            }))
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
                                .hover(move |s| s.bg(store.desktop.frame_hover()))
                                .tooltip(hint(PlatformChrome::current().hint_with_shortcut(
                                    "Add reference to the original draft",
                                    PlatformChrome::current().mod_return(),
                                )))
                                .on_press(move || store.ask_alan())
                                .child(
                                    styled("Ask Alan", ts::BODY, 18., move || {
                                        store.desktop.on_frame()
                                    })
                                    .font_weight(FontWeight::MEDIUM),
                                )
                                .child(
                                    styled(
                                        move || file().flatten().unwrap_or_default(),
                                        ts::SMALL,
                                        18.,
                                        move || store.desktop.on_frame(),
                                    )
                                    .tabular_nums(),
                                ),
                        )
                        .child(
                            row()
                                .h(px(30.))
                                .px(px(5.))
                                .cursor_pointer()
                                .hover(move |s| s.bg(store.desktop.frame_hover()))
                                .on_press(move || {
                                    store
                                        .desktop
                                        .menu
                                        .update(|m| *m = (*m != Some("Ask")).then_some("Ask"))
                                })
                                .child(symbol(
                                    include_str!("../../assets/iconmcp/chevron-down.path"),
                                    move || store.desktop.on_frame(),
                                )),
                        )
                },
            ))
        },
    ))
}

fn monitor_label(s: super::agents_monitor::MonitorSummary) -> String {
    let needs = if s.needs_you == 1 {
        "needs you"
    } else {
        "need you"
    };
    match (s.needs_you, s.running) {
        (0, 0) if s.total == 0 => "Agents".into(),
        (0, 0) if s.held_or_paused > 0 => format!("{} paused", s.held_or_paused),
        (0, 0) => format!("{} live", s.total),
        (0, r) => format!("{r} running"),
        (n, 0) => format!("{n} {needs}"),
        (n, r) => format!("{n} {needs}  ·  {r} running"),
    }
}

pub(super) fn agents_monitor_capsule(store: Store) -> View {
    let summary = computed(move || {
        store
            .instances
            .with(|list| super::agents_monitor::summarize(list))
    });
    let d = store.desktop;
    row()
        .cursor_pointer()
        .h(px(28.))
        .px(px(7.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(move || {
            if d.agents_monitor.get() {
                d.frame_hover()
            } else {
                ink::clear()
            }
        })
        .hover(move |s| s.bg(d.frame_hover()))
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(move || summary.get().tooltip_text())
        .tooltip(hint(move || summary.get().tooltip_text()))
        .on_press(move || store.toggle_agents_monitor())
        .child(symbol(
            include_str!("../../assets/iconmcp/activity.path"),
            move || {
                if summary.get().needs_you > 0 {
                    if d.look().klein {
                        hex(0xffdb91)
                    } else {
                        ink::wait()
                    }
                } else if d.look().klein {
                    d.on_frame()
                } else {
                    ink::accent()
                }
            },
        ))
        .child(
            styled(
                move || monitor_label(summary.get()),
                ts::BODY,
                19.,
                move || d.on_frame(),
            )
            .tabular_nums(),
        )
        .child(symbol(
            include_str!("../../assets/iconmcp/chevron-down.path"),
            move || d.on_frame(),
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
                .hover(move |s| s.bg(store.desktop.frame_hover()))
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
                        if store.desktop.look().klein {
                            store.desktop.on_frame()
                        } else if ready {
                            ink::run()
                        } else {
                            ink::accent()
                        }
                    },
                ))
        },
    ))
}

pub(crate) fn monitor_left() -> Points {
    let left = nsh_core::element::desktop::title_bar().left.0;
    px(PlatformChrome::current().bar_leading_padding(left))
}

fn bar_right() -> Points {
    let right = nsh_core::element::desktop::title_bar().right.0;
    px(PlatformChrome::current().bar_trailing_padding(right))
}

pub(crate) fn bar(store: Store) -> View {
    let d = store.desktop;
    let chrome = PlatformChrome::current();

    let now = || chrono::Local::now().format("%H:%M").to_string();
    let clock = signal(now());
    drop(spawn(async move {
        loop {
            let seconds = chrono::Local::now().timestamp().rem_euclid(60);
            nsh_core::element::timer(std::time::Duration::from_secs((60 - seconds) as u64)).await;
            clock.set(now());
        }
    }));
    row()
        .relative()
        .h(px(chrome.bar_height))
        .flex_shrink_0()
        .pl(monitor_left)
        .pr(bar_right)
        .gap(px(8.))
        .bg(move || d.frame())
        .child(agents_monitor_capsule(store))
        .child(selection(store))
        .child(view().flex_1().h_full().window_drag(true))
        .child(update_pill(store))
        .child(
            row()
                .w(px(29.))
                .h(px(28.))
                .justify_center()
                .rounded(px(7.))
                .cursor_pointer()
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label("Settings")
                .tooltip(hint(
                    chrome.hint_with_shortcut("Settings", &chrome.mod_key(",")),
                ))
                .hover(move |s| s.bg(d.frame_hover()))
                .on_press(move || store.open_settings())
                .child(symbol(
                    include_str!("../../assets/iconmcp/settings.path"),
                    move || d.on_frame(),
                )),
        )
        .child(when(
            move || store.window_width.get() > 620.,
            move || {
                text(move || clock.get())
                    .text_size(px(ts::BODY))
                    .tabular_nums()
                    .text_color(move || d.on_frame())
            },
        ))
        .child(
            row()
                .absolute()
                .left(move || px((store.window_width.get() - 57.) / 2.))
                .top(px(5.))
                .h(px(30.))
                .w(px(57.))
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label("Alan menu")
                .justify_center()
                .rounded(px(7.))
                .cursor_pointer()
                .hover(move |s| s.bg(d.frame_hover()))
                .on_press(move || {
                    d.menu
                        .update(|m| *m = (*m != Some("Alan")).then_some("Alan"))
                })
                .child(
                    canvas(move || {
                        Painter::new()
                            .fill_color(d.on_frame())
                            .fill_svg(include_str!("alan.path"))
                    })
                    .w(px(43.))
                    .h(px(22.)),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::{super::agents_monitor::MonitorSummary, monitor_label};
    #[test]
    fn monitor_keeps_running_count_while_a_decision_is_pending() {
        let mut s = MonitorSummary {
            total: 3,
            needs_you: 1,
            external: 1,
            running: 2,
            ..Default::default()
        };
        assert_eq!(monitor_label(s), "1 needs you  ·  2 running");
        s.needs_you = 0;
        assert_eq!(monitor_label(s), "2 running");
        assert_eq!(monitor_label(MonitorSummary::default()), "Agents");
    }
}
