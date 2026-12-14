use super::{
    Target, instance,
    layout::{GAP, Id},
    namespace,
};
use crate::{
    canvas,
    components::*,
    model::{Activity, Role},
    state::{Link, StageTab, Store, preview},
};
use nsh_core::{
    element::{PanEvent, ScrollEvent, desktop::title_bar},
    prelude::*,
};

pub(super) fn tag_color(active: bool) -> Hsla {
    match (is_dark(), active) {
        (false, true) => hex(0xdffafa),
        (false, false) => hex(0xeaffff),
        (true, true) => hex(0x164545),
        (true, false) => hex(0x203738),
    }
}
fn desk() -> Hsla {
    hex(if is_dark() { 0x333e3b } else { 0xb4bab6 })
}
fn hint(label: impl IntoReactive<SharedString>) -> View {
    view()
        .bg(ink::text())
        .px(px(10.))
        .py(px(6.))
        .child(small(label).text_color(ink::card()))
}
fn action(label: &'static str, f: impl Fn() + 'static) -> View {
    view()
        .cursor_pointer()
        .hover(|s| s.bg(ink::select()))
        .px(px(4.))
        .py(px(5.))
        .on_press(f)
        .child(mono(label).text_color(ink::text()))
}
fn project(store: Store, target: &Target) -> String {
    if let Target::Blank(env) = target {
        super::blank::label(store, env)
    } else if let Some(key) = target.boot() {
        instance(store, key).map(|i| i.label()).unwrap_or_default()
    } else if let Target::Project(key) = target {
        store.projects.with(|p| {
            p.iter()
                .find(|p| &p.project_key == key)
                .map(|p| p.display_name())
                .unwrap_or_default()
        })
    } else {
        "Alan".into()
    }
}
fn tag_project(store: Store, id: Id) -> String {
    let t = target(store, id);
    let label = project(store, &t);
    if let Some(key) = t.boot()
        && store
            .instances
            .with(|list| list.iter().any(|i| i.key() != key && i.label() == label))
    {
        format!(
            "{}·{}",
            preview(&label, 10),
            key.chars().take(4).collect::<String>()
        )
    } else {
        label
    }
}
fn path(store: Store, target: &Target) -> String {
    match target {
        Target::Agent(_, p) => p.clone(),
        Target::Namespace(k) => store
            .desktop
            .pages
            .with(|m| m.get(k).map(|p| p.path.clone()).unwrap_or_default()),
        _ => String::new(),
    }
}
fn topic(store: Store, t: &Target) -> String {
    match t {
        Target::Agent(k, p) => instance(store, k)
            .and_then(|i| {
                let messages = if i.snap.agent == *p {
                    &i.snap.messages
                } else {
                    &i.snap.peers.iter().find(|peer| peer.path == *p)?.messages
                };
                messages
                    .iter()
                    .find(|m| matches!(m.role, Role::User | Role::Command))
                    .map(|m| preview(&m.text, 52).replace('\n', " "))
            })
            .unwrap_or_else(|| "Alan Agent".into()),
        Target::Namespace(_) => "Namespace".into(),
        Target::Project(_) => "Project".into(),
        Target::Blank(_) => "New".into(),
        Target::Settings => "Settings".into(),
        Target::Home => "Desktop".into(),
    }
}
pub(super) fn description(store: Store, t: &Target) -> String {
    let boot = t
        .boot()
        .and_then(|k| instance(store, k))
        .map(|i| i.candidate.short_id())
        .unwrap_or_default();
    format!(
        "{}   ·   {}   {}   {}",
        topic(store, t),
        project(store, t),
        path(store, t),
        boot
    )
}
fn target(store: Store, id: Id) -> Target {
    store
        .desktop
        .board
        .with(|b| b.tile(id).map(|t| t.target.clone()).unwrap_or(Target::Home))
}
fn active(store: Store, id: Id) -> bool {
    store.desktop.board.with(|b| b.active == Some(id))
}

pub(crate) fn bar(store: Store) -> View {
    let d = store.desktop;
    let work = move || {
        store
            .instances
            .with(|list| crate::activity::Work::total(list).summary())
    };
    row()
        .h(px(crate::BAR))
        .pl(move || px(title_bar().left.0.max(76.) + 8.))
        .pr(px(12.))
        .gap(px(10.))
        .bg(ink::window())
        .child(
            row()
                .cursor_pointer()
                .tooltip(hint("Overview   ⌘0"))
                .on_press(move || {
                    d.board.update(|b| b.overview = !b.overview);
                    d.reveal.update(|n| *n += 1);
                })
                .child(
                    view().bg(ink::accent()).px(px(5.)).py(px(3.)).child(
                        mono("a9")
                            .text_color(hex(0xffffff))
                            .font_weight(FontWeight::BOLD),
                    ),
                )
                .child(title("Alan")),
        )
        .child(
            row()
                .gap(px(0.))
                .child(action("+ New", move || store.new_view()).tooltip(hint("New view   ⌘N")))
                .child(
                    action("▾", move || d.menu.update(|m| *m = !*m))
                        .tooltip(hint("More ways to open")),
                ),
        )
        .child(view().flex_1().h_full().window_drag(true))
        .child(when(
            move || store.toast.get().is_some() || store.viewport_notice.get().is_some(),
            move || {
                view().max_w(px(292.)).child(
                    small(move || {
                        store
                            .toast
                            .get()
                            .map(|(m, _)| m)
                            .or_else(|| {
                                store
                                    .viewport_notice
                                    .get()
                                    .map(|hint| format!("Viewport hint · {hint}"))
                            })
                            .unwrap_or_default()
                    })
                    .text_color(move || {
                        if store.toast.get().is_some_and(|(_, ok)| !ok) {
                            ink::danger()
                        } else {
                            ink::muted()
                        }
                    })
                    .truncate(),
                )
            },
        ))
        .child(
            view()
                .cursor_pointer()
                .on_press(move || store.quick("running"))
                .child(small(move || format!("▪  {}", work())).text_color(ink::run())),
        )
        .child(
            view()
                .cursor_pointer()
                .on_press(move || store.quick("needs you"))
                .child(
                    small(move || format!("▪  {} needs you", store.attention().len()))
                        .text_color(ink::wait()),
                ),
        )
        .child(
            action("Tile", move || {
                d.board.update(|b| b.retile(b.columns % 3 + 1));
                d.reveal.update(|n| *n += 1);
            })
            .tooltip(hint("Cycle one, two or three columns")),
        )
        .child(action("‹", move || store.step(-1)))
        .child(mono_small(move || {
            d.board.with(|b| {
                format!(
                    "{} / {}",
                    b.visible()
                        .position(|t| Some(t.id) == b.active)
                        .map_or(0, |p| p + 1),
                    b.visible().count()
                )
            })
        }))
        .child(action("›", move || store.step(1)))
}

pub(crate) fn menu(store: Store) -> View {
    let d = store.desktop;
    let item = move |label: &'static str, detail: &'static str, click: fn(Store)| {
        column()
            .gap(px(2.))
            .px(px(16.))
            .py(px(10.))
            .cursor_pointer()
            .hover(|s| s.bg(ink::accent_wash()))
            .on_press(move || {
                d.menu.set(false);
                click(store)
            })
            .child(body(label).font_weight(FontWeight::SEMIBOLD))
            .child(caption(detail))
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
                .on_press(move || d.menu.set(false)),
        )
        .child(
            column()
                .absolute()
                .left(px(158.))
                .w(px(306.))
                .bg(ink::card())
                .border_1()
                .border_color(ink::line_strong())
                .shadow(floating())
                .child(item("Open project…", "Choose a folder    ⌘O", |s| {
                    s.pick_project()
                }))
                .child(item("New Agent", "Read-only background task", |s| {
                    s.delegate()
                }))
                .child(item("Quick Chat", "Temporary scratchpad", |s| {
                    s.open_scratchpad()
                }))
                .child(item(
                    "Settings",
                    "Providers, MCP, skills, memory    ⌘,",
                    |s| s.open_settings(),
                ))
                .child(divider_h())
                .child(item(
                    "New instance",
                    "Independent Root in this project",
                    |s| s.independent(None),
                ))
                .child(item(
                    "Session history",
                    "Browse and resume in a new instance",
                    |s| s.browse_active(namespace::HISTORY),
                ))
                .child(item("Namespace", "Browse the attached aP file tree", |s| {
                    s.browse_active("/")
                })),
        )
}

fn tag(store: Store, id: Id) -> View {
    let d = store.desktop;
    let initial = target(store, id);
    let blank = matches!(initial, Target::Blank(_));
    let ns = matches!(initial, Target::Namespace(_));
    let is_settings = matches!(initial, Target::Settings);
    let is_agent_like = !blank && !ns && !is_settings;
    let is_running = move || {
        active(store, id)
            && store
                .focused()
                .is_some_and(|i| i.snap_current() && i.snap.activity == Activity::Running)
    };
    let is_paused = move || {
        active(store, id)
            && store.focused().is_some_and(|i| {
                i.snap_current() && i.snap.queue.paused && i.snap.activity != Activity::Running
            })
    };
    let mut bar = row()
        .h(px(38.))
        .flex_shrink_0()
        .gap(px(6.))
        .px(px(6.))
        .bg(move || tag_color(active(store, id)))
        .overflow_hidden()
        .child(
            view()
                .w(px(28.))
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .tooltip(hint("Click to zoom · Drag to reorder"))
                .on_press(move || {
                    d.board.update(|b| b.zoom(id));
                    store.activate(id);
                })
                .on_pan_end(move |ev: &PanEvent| {
                    if !ev.cancelled {
                        d.board.update(|b| b.move_by(id, ev.translation.x.0));
                        store.activate(id);
                    }
                })
                .child(
                    view()
                        .w(px(12.))
                        .h(px(12.))
                        .border_1()
                        .border_color(ink::muted())
                        .bg(move || {
                            if active(store, id) {
                                hex(0x82cecc)
                            } else {
                                ink::clear()
                            }
                        }),
                ),
        )
        .child(
            view()
                .max_w(px(138.))
                .cursor_pointer()
                .on_press(move || store.activate(id))
                .child(
                    mono(move || tag_project(store, id))
                        .font_weight(FontWeight::BOLD)
                        .truncate(),
                ),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.))
                .cursor_pointer()
                .on_press(move || store.activate(id))
                .child(
                    mono(move || {
                        let t = target(store, id);
                        let p = path(store, &t);
                        if ns && !p.is_empty() {
                            format!("/ Namespace · {p}")
                        } else {
                            format!("/ {}", topic(store, &t))
                        }
                    })
                    .truncate(),
                ),
        );
    if ns {
        for (label, p) in [("Root", "/"), ("History", namespace::HISTORY)] {
            bar = bar.child(action(label, move || {
                if let Some(k) = target(store, id).boot() {
                    store.browse(k.into(), p.into())
                }
            }));
        }
    } else if is_agent_like {
        bar = bar
            .child(when(is_running, move || {
                row()
                    .gap(px(6.))
                    .child(status_dot(7.0, ink::run))
                    .child(caption("running").text_color(ink::run()))
                    .child(action("Stop", move || store.interrupt()))
            }))
            .child(when(is_paused, move || {
                action("Continue", move || store.continue_queue())
            }));
        for (label, tab) in [
            ("Chat", StageTab::Conversation),
            ("Tape", StageTab::Tape),
            ("Changes", StageTab::Changes),
        ] {
            let selected = move || {
                if active(store, id) {
                    store.stage_tab.get() == tab
                } else {
                    tab == StageTab::Conversation
                }
            };
            bar = bar.child(
                column()
                    .h_full()
                    .px(px(4.))
                    .justify_center()
                    .cursor_pointer()
                    .on_press(move || store.activate_tab(id, tab))
                    .child(small(label).text_color(move || {
                        if selected() {
                            ink::accent()
                        } else {
                            ink::muted()
                        }
                    }))
                    .child(
                        view()
                            .absolute()
                            .bottom(px(0.))
                            .h(px(2.))
                            .w_full()
                            .bg(move || {
                                if selected() {
                                    ink::accent()
                                } else {
                                    ink::clear()
                                }
                            }),
                    ),
            );
        }
    }
    bar.child(action("Hide", move || store.dismiss(id, false)))
        .child(
            action("Close", move || {
                let has_blank_draft = blank
                    && store
                        .desktop
                        .blank_text
                        .with_untracked(|m| m.get(&id).is_some_and(|s| !s.trim().is_empty()));
                if has_blank_draft {
                    store.request_confirm(
                    "Discard unsent draft?",
                    "This view has an unsent draft that has not been submitted to any Alan host.",
                    "Discard & Close",
                    move || store.dismiss(id, true),
                );
                } else {
                    store.dismiss(id, true);
                }
            })
            .tooltip(hint(if blank {
                "Discard blank view and draft"
            } else {
                "Close view · Agent keeps running"
            })),
        )
}
fn passive(store: Store, id: Id) -> View {
    let messages = move || {
        if let Target::Agent(k, p) = target(store, id)
            && let Some(i) = instance(store, &k)
        {
            if i.snap.agent == p {
                return i.snap.messages;
            }
            if let Some(peer) = i.snap.peers.into_iter().find(|peer| peer.path == p) {
                return peer.messages;
            }
        }
        vec![]
    };
    column()
        .flex_1()
        .min_h(px(0.))
        .cursor_pointer()
        .on_press(move || store.activate(id))
        .child(
            scroll().flex_1().min_h(px(0.)).child(
                column()
                    .p(px(22.))
                    .gap(px(18.))
                    .child(when(
                        move || messages().is_empty(),
                        move || {
                            small(move || {
                                target(store, id)
                                    .boot()
                                    .and_then(|k| instance(store, k))
                                    .map_or_else(|| "Open project".into(), |i| i.state_text())
                            })
                        },
                    ))
                    .child(each(
                        move || {
                            messages()
                                .into_iter()
                                .rev()
                                .take(6)
                                .collect::<Vec<_>>()
                                .into_iter()
                                .rev()
                                .enumerate()
                                .collect::<Vec<_>>()
                        },
                        |(n, m): &(usize, crate::model::Message)| {
                            (*n, crate::model::content_hash(m))
                        },
                        |m, _| canvas::message_row(m.get().1),
                    ))
                    .child(body(move || {
                        if let Target::Agent(k, p) = target(store, id)
                            && let Some(i) = instance(store, &k)
                            && i.agent_path() == p
                        {
                            return i.live;
                        }
                        String::new()
                    })),
            ),
        )
        .child(
            view()
                .m(px(18.))
                .p(px(14.))
                .h(px(72.))
                .bg(ink::well())
                .border_1()
                .border_color(ink::line())
                .child(small(move || {
                    store.desktop.drafts.with(|m| {
                        m.get(&target(store, id))
                            .map(|d| preview(&d.text, 80))
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "Click to focus…".into())
                    })
                })),
        )
}

fn tile(store: Store, id: Id) -> View {
    let d = store.desktop;
    let mut content = column()
        .gap(px(0.))
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .overflow_hidden();
    if let Target::Blank(env) = target(store, id) {
        content = content.child(super::blank::render(store, id, env));
    } else if let Target::Namespace(key) = target(store, id) {
        content = content.child(namespace::render(store, key));
    } else if target(store, id) == Target::Settings {
        content = content.child(
            view()
                .flex()
                .flex_row()
                .flex_1()
                .min_w(px(0.))
                .min_h(px(0.))
                .child(crate::settings::render_rail(store))
                .child(divider_v())
                .child(
                    view()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .min_h(px(0.))
                        .child(crate::settings::render_page(store)),
                ),
        );
    } else {
        let switching = move || {
            active(store, id)
                && store
                    .focused()
                    .is_some_and(|i| i.link == Link::Live && !i.snap_current())
        };
        let issue = move || {
            store
                .focused()
                .filter(|i| i.link == Link::Live && i.snap_current() && active(store, id))
                .and_then(|i| i.snap.child_issue)
        };
        // A one-off Agent may have exited. Its canvas and event file can
        // both be gone by the time the user returns to this tile.
        let results = move || match target(store, id) {
            Target::Agent(boot, agent) => store.child_results(&boot, &agent),
            _ => Vec::new(),
        };
        content = content
            .child(when(
                move || active(store, id) && !results().is_empty(),
                move || {
                    scroll()
                        .h(move || px((results().len().min(2) * 21 + 6) as f32))
                        .child(mono_small(move || results().join("\n")))
                },
            ))
            .child(when(
                move || active(store, id) && !switching() && issue().is_none(),
                move || canvas::render(store),
            ))
            .child(when(
                move || issue().is_some(),
                move || {
                    column()
                        .p(px(20.))
                        .gap(px(8.))
                        .child(body(move || match issue() {
                            Some(crate::client::ChildIssue::Exited) => "This Agent has exited.",
                            _ => "Agent unavailable. Waiting for its Tape…",
                        }))
                        .child(action("Open Root", move || {
                            if let Some(i) = store.focused()
                                && issue().is_some()
                            {
                                store.open_agent(i.key().to_owned(), i.snap.root_agent, false);
                            }
                        }))
                },
            ))
            .child(when(switching, move || {
                column().p(px(20.)).child(small("Reading Agent…"))
            }))
            .child(when(move || !active(store, id), move || passive(store, id)));
    }
    column()
        .relative()
        .gap(px(0.))
        .flex_shrink_0()
        .h_full()
        .w(move || px(d.board.with(|b| b.tile(id).map_or(0., |t| b.width(t)))))
        .overflow_hidden()
        .border_1()
        .border_color(move || {
            if active(store, id) {
                ink::accent()
            } else {
                ink::line()
            }
        })
        .bg(ink::card())
        .child(tag(store, id))
        .child(divider_h())
        .child(
            view()
                .flex()
                .flex_row()
                .flex_1()
                .min_h(px(0.))
                .child(view().w(px(4.)).bg(move || {
                    let hue = crate::avatar::seed_color(&project(store, &target(store, id)));
                    if active(store, id) {
                        hue
                    } else {
                        hue.opacity(0.45)
                    }
                }))
                .child(content),
        )
        .child(
            view()
                .absolute()
                .right(px(0.))
                .top(px(0.))
                .w(px(5.))
                .h_full()
                .hover(|s| s.bg(ink::accent()))
                .on_pan_end(move |ev: &PanEvent| {
                    if !ev.cancelled {
                        d.board.update(|b| b.resize(id, ev.translation.x.0));
                        d.reveal.update(|n| *n += 1);
                    }
                }),
        )
}

pub(crate) fn render(store: Store) -> View {
    let d = store.desktop;
    let belt = element_ref();
    let x = signal(0f32);
    let map = signal(1f32);
    let jump = move |value: f32| {
        let offset = d
            .board
            .with_untracked(|b| value.clamp(0., b.extent() - b.viewport));
        x.set(offset);
        belt.scroll_to(point(px(offset), px(0.)), false);
    };
    effect(move || {
        d.reveal.get();
        let next = d
            .board
            .with_untracked(|b| b.active.map_or(0., |id| b.reveal(id, x.get_untracked())));
        jump(next);
    });
    let available = move || d.board.with(|b| !b.overview && b.active.is_some());
    let list = move || {
        d.board
            .with(|b| b.visible().map(|t| t.id).collect::<Vec<_>>())
    };
    let workspace = column()
        .flex_1()
        .min_h(px(0.))
        .bg(desk())
        .overflow_hidden()
        .on_layout(move |bounds: &Bounds<Points>| {
            let width = bounds.size.width.0;
            if width > 0. && d.board.with_untracked(|b| (width - b.viewport).abs() > 0.5) {
                d.board.update(|b| b.viewport = width);
                d.reveal.update(|n| *n += 1);
            }
        })
        .child(when(available, move || {
            scroll()
                .horizontal()
                .element_ref(&belt)
                .flex_1()
                .min_w(px(0.))
                .on_scroll(move |e: &ScrollEvent| x.set(e.offset.x.0))
                .child(
                    view()
                        .flex()
                        .flex_row()
                        .h_full()
                        .p(px(GAP))
                        .gap(px(GAP))
                        .child(each(list, |id: &Id| *id, move |v, _| tile(store, v.get()))),
                )
        }))
        .child(when(
            move || d.board.with(|b| !b.overview && b.active.is_none()),
            move || {
                view()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .p(px(24.))
                    .child(
                        card()
                            .w(px(440.))
                            .p(px(24.))
                            .gap(px(14.))
                            .child(title("Alan OS Desktop"))
                            .child(small(
                                "Open a project, start a new view, or press ⌘K to jump anywhere.",
                            ))
                            .child(
                                row()
                                    .gap(px(8.))
                                    .child(button("New view", Tone::Primary, move || {
                                        store.new_view();
                                    }))
                                    .child(button("Open project…", Tone::Plain, move || {
                                        store.pick_project();
                                    }))
                                    .child(button("Quick Chat", Tone::Quiet, move || {
                                        store.open_scratchpad();
                                    }))
                                    .child(button("Settings", Tone::Quiet, move || {
                                        store.open_settings();
                                    })),
                            ),
                    )
            },
        ));
    let drag = signal(None::<(f32, f32)>);
    let axis = row()
        .relative()
        .gap(px(0.))
        .h(px(34.))
        .flex_1()
        .bg(desk())
        .overflow_hidden()
        .on_layout(move |bounds: &Bounds<Points>| {
            let w = bounds.size.width.0;
            if w > 0. && (map.get_untracked() - w).abs() > 0.5 {
                map.set(w);
            }
        })
        .on_pan_start(move |ev: &PanEvent| drag.set(Some((ev.origin.x.0, x.get_untracked()))))
        .on_pan_end(move |ev: &PanEvent| {
            if let Some((_, start)) = drag.get_untracked()
                && !ev.cancelled
            {
                jump(
                    start
                        + ev.translation.x.0 / map.get_untracked()
                            * d.board.with_untracked(|b| b.extent()),
                );
            }
            drag.set(None);
        })
        .on_mouse_move(move |ev: &nsh_core::MouseEvent| {
            if let Some((origin, start)) = drag.get_untracked()
                && ev.pressed_button.is_some()
            {
                jump(
                    start
                        + (ev.page_position.x.0 - origin) / map.get_untracked()
                            * d.board.with_untracked(|b| b.extent()),
                );
            }
        })
        .child(each(
            list,
            |id: &Id| *id,
            move |v, _| mini(store, v.get(), map, false),
        ))
        .child(
            view()
                .absolute()
                .top(px(0.))
                .h_full()
                .left(move || px(d.board.with(|b| map.get() * x.get() / b.extent())))
                .w(move || px(d.board.with(|b| map.get() * b.viewport / b.extent())))
                .border_2()
                .border_color(move || {
                    if d.board.with(|b| b.active.is_some() && !b.overview) {
                        ink::accent()
                    } else {
                        ink::clear()
                    }
                })
                .pointer_events(PointerEvents::None),
        );
    let dock = row()
        .h(px(48.))
        .flex_shrink_0()
        .px(px(12.))
        .gap(px(14.))
        .bg(ink::window())
        .child(
            row()
                .cursor_pointer()
                .on_press(move || store.quick(""))
                .child(body("Open").font_weight(FontWeight::SEMIBOLD))
                .child(mono_small("⌘K")),
        )
        .child(axis)
        .child(each(
            move || {
                d.board.with(|b| {
                    b.tiles
                        .iter()
                        .filter(|t| t.hidden)
                        .map(|t| t.id)
                        .collect::<Vec<_>>()
                })
            },
            |id: &Id| *id,
            move |v, _| mini(store, v.get(), map, true),
        ))
        .child(
            column()
                .items_center()
                .gap(px(2.))
                .cursor_pointer()
                .p(px(6.))
                .tooltip(hint("Show or restore desktop   ⌘0"))
                .on_press(move || store.toggle_desktop())
                .child(
                    view()
                        .w(px(17.))
                        .h(px(12.))
                        .border_1()
                        .border_color(ink::text()),
                )
                .child(view().w(px(10.)).h(px(1.)).bg(ink::text())),
        );
    column()
        .flex_1()
        .min_w(px(0.))
        .gap(px(0.))
        .child(workspace)
        .child(dock)
}

// The thumbnail contains only geometry. Its text lives in the native hover overlay.
fn mini(store: Store, id: Id, map: Signal<f32>, hidden: bool) -> View {
    let d = store.desktop;
    let mut panel = column()
        .h(px(26.))
        .gap(px(0.))
        .bg(move || {
            if active(store, id) {
                if is_dark() {
                    hex(0x20334d)
                } else {
                    hex(0xeaf1ff)
                }
            } else {
                ink::card()
            }
        })
        .cursor_pointer()
        .border_1()
        .border_color(move || {
            if active(store, id) {
                ink::accent()
            } else {
                ink::muted()
            }
        })
        .overflow_hidden()
        .tooltip(hint(move || description(store, &target(store, id))))
        .on_press(move || store.activate(id))
        .child(view().h(px(5.)).bg(move || tag_color(active(store, id))))
        .child(
            row()
                .px(px(6.))
                .gap(px(5.))
                .h(px(17.))
                .child(view().w(px(4.)).h(px(10.)).bg(move || {
                    let t = target(store, id);
                    if matches!(t, Target::Namespace(_)) {
                        ink::run()
                    } else {
                        crate::avatar::seed_color(&project(store, &t))
                    }
                }))
                .child(
                    column()
                        .gap(px(2.))
                        .flex_1()
                        .max_w(px(64.))
                        .child(view().h(px(2.)).bg(ink::line_strong()))
                        .child(view().h(px(2.)).mr(px(10.)).bg(ink::line_strong()))
                        .child(view().h(px(2.)).mr(px(22.)).bg(ink::line())),
                ),
        )
        .child(
            view()
                .absolute()
                .bottom(px(4.))
                .right(px(5.))
                .w(px(5.))
                .h(px(5.))
                .bg(move || {
                    if let Target::Agent(k, p) = target(store, id)
                        && let Some(i) = instance(store, &k)
                    {
                        match i.agent_status(&p) {
                            "needs you" => return ink::wait(),
                            "running" => return ink::run(),
                            _ if !active(store, id)
                                && i.snap.messages.iter().any(|m| m.role == Role::Assistant) =>
                            {
                                return ink::accent();
                            }
                            _ => {}
                        }
                    }
                    ink::clear()
                }),
        );
    if hidden {
        panel = panel.w(px(32.)).opacity(0.65);
    } else {
        panel = panel
            .absolute()
            .top(px(4.))
            .left(move || px(d.board.with(|b| map.get() * b.start(id) / b.extent())))
            .w(move || {
                px(d.board.with(|b| {
                    b.tile(id)
                        .map_or(0., |t| map.get() * b.width(t) / b.extent())
                }))
            });
    }
    panel
}
