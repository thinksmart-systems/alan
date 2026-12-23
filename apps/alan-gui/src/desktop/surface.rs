use super::{Target, instance, layout::Id, namespace};
use crate::{
    agent_bridge::ids,
    canvas,
    components::*,
    model::Role,
    state::{Link, StageTab, Store, preview},
};
use nsh_core::{
    element::{PanEvent, ScrollEvent, desktop::title_bar},
    prelude::*,
};
use nsh_ui_sdk::AgentViewExt;

pub(super) fn tag_color(active: bool) -> Hsla {
    match (is_dark(), active) {
        (false, true) => hex(0xd9f6f7),
        (false, false) => hex(0xebefed),
        (true, true) => hex(0x1e414c),
        (true, false) => hex(0x242e3b),
    }
}
fn desk() -> Hsla {
    hex(if is_dark() { 0x0f141e } else { 0xddded9 })
}
pub(crate) fn hint(label: impl IntoReactive<SharedString>) -> View {
    view()
        .bg(ink::text)
        .px(px(10.))
        .py(px(6.))
        .child(styled(label, ts::SMALL, 17., ink::card))
}
fn action(label: impl IntoReactive<SharedString>, f: impl Fn() + 'static) -> View {
    view()
        .cursor_pointer()
        .hover(|s| s.bg(ink::select()))
        .px(px(4.))
        .py(px(5.))
        .on_press(f)
        .child(body(label))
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
    if t.boot()
        .and_then(|key| instance(store, key))
        .is_some_and(|i| i.is_scratchpad())
    {
        return "Alan Agent".into();
    }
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
        Target::Diff(_) => "/mnt/branch".into(),
        Target::Namespace(k) => store
            .desktop
            .pages
            .with(|m| m.get(k).map(|p| p.path.clone()).unwrap_or_default()),
        _ => String::new(),
    }
}
fn agent_messages(store: Store, target: &Target) -> Vec<crate::model::Message> {
    if let Target::Agent(k, p) = target
        && let Some(i) = instance(store, k)
    {
        if i.snap.agent == *p {
            return i.snap.messages;
        }
        if let Some(peer) = i.snap.peers.into_iter().find(|peer| peer.path == *p) {
            return peer.messages;
        }
    }
    vec![]
}
pub(super) fn topic(store: Store, t: &Target) -> String {
    match t {
        Target::Agent(..) => agent_messages(store, t)
            .into_iter()
            .find(|m| matches!(m.role, Role::User | Role::Command))
            .map(|m| preview(&m.text, 52).replace('\n', " "))
            .unwrap_or_else(|| "Alan Agent".into()),
        Target::Namespace(_) => "Namespace".into(),
        Target::Diff(_) => "Diff".into(),
        Target::Project(_) => "Project".into(),
        Target::Blank(_) => "Draft".into(),
        Target::RestoringSlot(_) => "Restoring".into(),
        Target::Welcome => "Welcome".into(),
        Target::Settings => "Settings".into(),
        Target::Home => "Desktop".into(),
    }
}
pub(super) fn description(store: Store, t: &Target) -> String {
    let boot = t
        .boot()
        .and_then(|k| instance(store, k))
        .filter(|i| i.project_name.is_some())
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

/// True when this tile owns the live `canvas::render` surface.
/// Stays true when focus moves to a non-Agent tile (Settings, Diff, Namespace,
/// Welcome) so opening utility tiles never alters or unmounts the chat view.
pub(super) fn owns_canvas(store: Store, id: Id) -> bool {
    if active(store, id) {
        return true;
    }
    let t = target(store, id);
    matches!(t, Target::Agent(..) | Target::Project(_))
        && store.desktop.owner.with(|o| *o == t)
        && store.desktop.board.with(|b| {
            let active_same = b
                .active
                .and_then(|aid| b.tile(aid))
                .is_some_and(|at| at.target == t);
            !active_same
                && b.visible()
                    .find(|tile| tile.target == t)
                    .is_some_and(|first| first.id == id)
        })
}

pub(crate) fn bar(store: Store) -> View {
    let d = store.desktop;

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
        .h(px(crate::BAR))
        .flex_shrink_0()
        .pl(move || px(title_bar().left.0.max(76.) + 8.))
        .pr(px(16.))
        .gap(px(8.))
        .bg(|| hex(if is_dark() { 0x08216a } else { 0x002fa7 }))
        .child(
            row()
                .gap(px(6.))
                .cursor_pointer()
                .on_press(move || {
                    d.menu
                        .update(|m| *m = (*m != Some("Alan")).then_some("Alan"))
                })
                .child(
                    // Go Medium, 22 pt, tracking -1.1 pt. Outline the four glyphs
                    // from website/public/fonts/Go-Medium.woff2 for a stable wordmark.
                    canvas(|| {
                        Painter::new()
                            .fill_color(hex(0xffffff))
                            .fill_svg(include_str!("alan.path"))
                    })
                    .w(px(43.))
                    .h(px(22.)),
                )
                .child(icon16(
                    include_str!("../../assets/iconmcp/chevron-down.path"),
                    true,
                )),
        )
        .child(super::menu::selection(store))
        .child(view().flex_1().h_full().window_drag(true))
        .child(super::menu::update_pill(store))
        .child(super::menu::agents_monitor_capsule(store))
        .child(
            text(move || clock.get())
                .text_size(px(ts::BODY))
                .tabular_nums()
                .text_color(hex(0xffffff)),
        )
}

fn tag_button(label: &'static str, click: impl Fn() + 'static) -> View {
    view()
        .p(px(6.))
        .cursor_pointer()
        .hover(|s| s.bg(ink::select()))
        .tooltip(hint(label))
        .on_press(click)
}
fn tag(store: Store, id: Id) -> View {
    let d = store.desktop;
    let initial = target(store, id);
    let blank = matches!(initial, Target::Blank(_));
    let ns = matches!(initial, Target::Namespace(_));
    let standalone = matches!(initial, Target::Settings | Target::Welcome);
    let diff = matches!(initial, Target::Diff(_));
    let is_agent_like = !blank && !ns && !standalone && !diff;

    // Measure the two intrinsic groups without the flexible space between them.
    // Their size must not depend on the tile width, or reflow can feed back.
    let group = move |side: usize| {
        row()
            .h_full()
            .flex_shrink_0()
            .gap(px(6.))
            .on_layout(move |bounds: &Bounds<Points>| {
                d.measure_tag(id, side, bounds.size.width.0);
            })
    };
    let mut bar = group(0)
        .child(
            row()
                .w(px(21.))
                .h_full()
                .justify_center()
                .flex_shrink_0()
                .bg(move || {
                    if active(store, id) {
                        hex(0x8fdde3)
                    } else {
                        ink::line()
                    }
                })
                .cursor_pointer()
                .tooltip(hint("Drag to reorder"))
                .on_press(move || store.activate(id))
                .on_pan_end(move |ev: &PanEvent| {
                    if !ev.cancelled {
                        d.board.update(|b| b.move_by(id, ev.translation.x.0));
                        store.activate(id);
                    }
                })
                .child(
                    column()
                        .gap(px(3.))
                        .children((0..4).map(|_| view().w(px(9.)).h(px(1.)).bg(hex(0x365c70)))),
                ),
        )
        .child(
            view()
                .ml(px(5.))
                .mr(px(7.))
                .max_w(px(164.))
                .cursor_pointer()
                .tooltip(hint(move || description(store, &target(store, id))))
                .on_press(move || match target(store, id) {
                    Target::Agent(k, p) => store.browse_from(Some(id), k, p),
                    Target::Namespace(k) => store.browse_from(Some(id), k, "/".into()),
                    _ => store.activate(id),
                })
                .child(
                    body(move || match target(store, id) {
                        Target::Agent(..) => topic(store, &target(store, id)),
                        Target::Namespace(_) => path(store, &target(store, id))
                            .rsplit('/')
                            .next()
                            .filter(|n| !n.is_empty() && *n != "catalog")
                            .unwrap_or("Namespace")
                            .to_owned(),
                        Target::Blank(_) => "Alan Agent".to_string(),
                        Target::Diff(_) => format!("Diff  ·  {}", tag_project(store, id)),
                        Target::Project(_) => tag_project(store, id),
                        t => topic(store, &t),
                    })
                    .font_weight(FontWeight::MEDIUM)
                    .letter_spacing(px(-0.13))
                    .truncate(),
                ),
        )
        .child(when(
            move || !standalone && !diff,
            || view().w(px(1.)).h(px(14.)).bg(ink::line_strong),
        ));
    if blank {
        bar = bar.child(small("Draft").ml(px(5.)).text_color(ink::muted));
    }
    if ns || is_agent_like {
        let mut stage_tabs = row().h_full().gap(px(0.));
        if is_agent_like {
            stage_tabs = stage_tabs.agent_presence_target(ids::STAGE_TAB);
        }
        let labels = if ns {
            ["Files", "History"]
        } else {
            ["Chat", "Tape"]
        };
        for (index, label) in labels.into_iter().enumerate() {
            let secondary = index == 1;
            let selected = move || {
                let second = if ns {
                    path(store, &target(store, id)) == namespace::HISTORY
                } else {
                    owns_canvas(store, id) && store.stage_tab.get() == StageTab::Tape
                };
                second == secondary
            };
            stage_tabs = stage_tabs.child(
                column()
                    .h_full()
                    .px(px(6.))
                    .justify_center()
                    .cursor_pointer()
                    .on_press(move || {
                        if ns {
                            if selected() {
                                store.activate(id);
                            } else if let Target::Namespace(k) = target(store, id) {
                                store.browse_from(
                                    Some(id),
                                    k,
                                    if secondary { namespace::HISTORY } else { "/" }.into(),
                                );
                            }
                        } else {
                            store.activate_tab(
                                id,
                                if secondary {
                                    StageTab::Tape
                                } else {
                                    StageTab::Conversation
                                },
                            )
                        }
                    })
                    .child(
                        body(label)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || {
                                if selected() {
                                    ink::accent()
                                } else {
                                    ink::muted()
                                }
                            }),
                    )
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
        bar = bar.child(stage_tabs);
    }
    let leading = bar;
    let mut bar = group(1).gap(px(1.)).pl(px(7.)).pr(px(4.));
    if is_agent_like {
        bar = bar.child(
            tag_button("Context & Usage   ⌘I", move || {
                store.activate(id);
                store.toggle_drawer()
            })
            .agent_presence_target(ids::INSPECTOR_OPEN)
            .child(icon16(
                include_str!("../../assets/iconmcp/info.path"),
                false,
            )),
        );
    }
    let trailing = bar
        .child(when(
            move || d.board.with(|b| b.visible().nth(1).is_some()),
            move || {
                tag_button("Toggle full width   ⇧⌘F", move || {
                    store.toggle_width(id)
                })
                .child(each(
                    move || vec![d.board.with(|b| b.tile(id).is_some_and(|t| t.zoom))],
                    |z| *z,
                    |z, _| {
                        icon16(
                            if z.get() {
                                include_str!("../../assets/iconmcp/split-editor.path")
                            } else {
                                include_str!("../../assets/iconmcp/unfold-horizontal.path")
                            },
                            false,
                        )
                    },
                ))
            },
        ))
        .child(
            tag_button(
                if is_agent_like {
                    "Close view · Agent keeps running   ⇧⌘W"
                } else {
                    "Close view   ⇧⌘W"
                },
                move || store.close_view(id),
            )
            .child(icon16(
                include_str!("../../assets/iconmcp/close.path"),
                false,
            )),
        );
    row()
        .h(px(35.))
        .flex_shrink_0()
        .gap(px(0.))
        .bg(move || tag_color(active(store, id)))
        .child(leading)
        .child(view().flex_1())
        .child(trailing)
}
fn tile(store: Store, id: Id) -> View {
    let d = store.desktop;
    let mut content = column()
        .gap(px(0.))
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .overflow_hidden();
    if let Target::Blank(_) = target(store, id) {
        content = content.child(super::blank::render(store, id));
    } else if let Target::RestoringSlot(slot_id) = target(store, id) {
        content = content.child(crate::session_restore::render_restoring_tile(
            store, slot_id,
        ));
    } else if let Target::Diff(key) = target(store, id) {
        content = content.child(crate::changes_view::render(store, id, key));
    } else if let Target::Namespace(key) = target(store, id) {
        content = content.child(namespace::render(store, id, key));
    } else if target(store, id) == Target::Welcome {
        content = content.child(super::welcome::render(store, id));
    } else if target(store, id) == Target::Settings {
        content = content.child(
            view()
                .flex()
                .flex_row()
                .flex_1()
                .min_w(px(0.))
                .min_h(px(0.))
                .child(when(
                    move || !crate::settings::routing::compact(store),
                    move || {
                        row()
                            .h_full()
                            .gap(px(0.))
                            .child(crate::settings::render_rail(store))
                            .child(divider_v())
                    },
                ))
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
        if let Target::Agent(boot, _) = target(store, id) {
            content = content.child(crate::session_restore::render_restore_notice(store, boot));
        }
        let switching = move || {
            owns_canvas(store, id)
                && store
                    .focused()
                    .is_some_and(|i| i.link == Link::Live && !i.snap_current())
        };
        let issue = move || {
            store
                .focused()
                .filter(|i| i.link == Link::Live && i.snap_current() && owns_canvas(store, id))
                .and_then(|i| i.snap.child_issue)
        };
        // A one-off Agent may have exited. Its canvas and event file can
        // both be gone by the time the user returns to this tile.
        let results = move || match target(store, id) {
            Target::Agent(boot, agent) => store.child_results(&boot, &agent),
            _ => Vec::new(),
        };
        content = content
            .on_press(move || {
                if !active(store, id) {
                    store.activate(id);
                }
            })
            .child(when(
                move || owns_canvas(store, id) && !results().is_empty(),
                move || {
                    scroll()
                        .h(move || px((results().len().min(2) * 21 + 6) as f32))
                        .child(mono_small(move || results().join("\n")))
                },
            ))
            .child(when(
                move || owns_canvas(store, id) && !switching() && issue().is_none(),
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
            .child(when(
                move || !owns_canvas(store, id),
                move || {
                    let tile_target = move || target(store, id);
                    canvas::sibling_view(
                        store,
                        move || agent_messages(store, &tile_target()),
                        move || {
                            tile_target()
                                .boot()
                                .and_then(|k| instance(store, k))
                                .map_or_else(|| "Open project".into(), |i| i.state_text())
                        },
                        move || {
                            store.desktop.drafts.with(|m| {
                                m.get(&tile_target())
                                    .map(|d| d.text.clone())
                                    .unwrap_or_default()
                            })
                        },
                        move || match tile_target() {
                            Target::Agent(k, p)
                                if store.instances.with(|l| {
                                    l.iter().any(|i| i.key() == k && i.agent_path() == p)
                                }) =>
                            {
                                store.live_for(&k)
                            }
                            _ => String::new(),
                        },
                        move || store.activate(id),
                    )
                },
            ));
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
        .bg(move || {
            if matches!(target(store, id), Target::Namespace(_)) {
                ink::card()
            } else {
                ink::window()
            }
        })
        .child(tag(store, id))
        .child(divider_h())
        .child(
            view()
                .flex()
                .flex_row()
                .flex_1()
                .min_h(px(0.))
                .child(view().w(px(7.)).bg(move || {
                    if is_dark() {
                        hex(0x414749)
                    } else {
                        hex(0xdddcc5)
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
    let gap = move || px(d.board.with(|b| b.gap()));
    let list = move || {
        d.board.with(|b| {
            b.visible()
                .map(|t| (t.id, matches!(t.target, Target::Blank(_)), t.starting))
                .collect::<Vec<_>>()
        })
    };
    let workspace = column()
        .flex_1()
        .min_h(px(0.))
        .bg(desk)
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
                        .p(gap)
                        .gap(gap)
                        .child(each(list, |key| *key, move |v, _| tile(store, v.get().0))),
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
                        column()
                            .items_center()
                            .gap(px(18.))
                            .child(super::blank::rabbit().w(px(200.)).h(px(250.)))
                            .child(
                                row()
                                    .child(button("New chat", Tone::Primary, move || {
                                        store.new_view()
                                    }))
                                    .child(button("Quick Open", Tone::Plain, move || {
                                        store.quick("")
                                    })),
                            ),
                    )
            },
        ));
    let drag = signal(None::<(f32, f32)>);
    let axis = row()
        .relative()
        .gap(px(0.))
        .h(px(32.))
        .flex_1()
        .bg(desk)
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
            |key| *key,
            move |v, _| mini(store, v.get().0, map, false),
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
                    if d.board
                        .with(|b| b.extent() > b.viewport && b.active.is_some() && !b.overview)
                    {
                        ink::accent()
                    } else {
                        ink::clear()
                    }
                })
                .pointer_events(PointerEvents::None),
        );
    let dock = row()
        .h(px(44.))
        .flex_shrink_0()
        .px(px(4.))
        .gap(px(6.))
        .bg(ink::window)
        .child(
            row()
                .w(px(36.))
                .h(px(36.))
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(ink::accent_wash()))
                .tooltip(hint("Quick Open   ⌘K"))
                .on_press(move || store.quick(""))
                .agent_presence_target(ids::PALETTE_OPEN)
                .child(glyph(
                    "M18 10.5a7.5 7.5 0 1 1-15 0 7.5 7.5 0 0 1 15 0ZM16 16l6 6",
                )),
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
            row()
                .w(px(36.))
                .h(px(36.))
                .justify_center()
                .cursor_pointer()
                .tooltip(hint("Show or restore desktop   ⌘0"))
                .on_press(move || store.toggle_desktop())
                .child(glyph("M2 4h20v14H2zM9 21h6m-3-3v3")),
        );
    column()
        .flex_1()
        .min_w(px(0.))
        .gap(px(0.))
        .relative()
        .child(workspace)
        .child(dock)
        .child(when(
            move || store.toast.get().is_some() || store.viewport_notice.get().is_some(),
            move || {
                hint(move || {
                    store
                        .toast
                        .get()
                        .map(|(m, _)| m)
                        .or_else(|| store.viewport_notice.get())
                        .unwrap_or_default()
                })
                .absolute()
                .bottom(px(49.))
                .right(px(16.))
                .max_w(px(420.))
            },
        ))
}

// The thumbnail contains only geometry. Its text lives in the native hover overlay.
fn mini(store: Store, id: Id, map: Signal<f32>, hidden: bool) -> View {
    let d = store.desktop;
    let ns = matches!(target(store, id), Target::Namespace(_));
    let blank = matches!(target(store, id), Target::Blank(_));
    let selected = move || active(store, id) && d.board.with(|b| b.visible().count() > 1);
    let mut panel = column()
        .h(px(24.))
        .gap(px(0.))
        .bg(move || {
            if selected() {
                ink::accent_wash()
            } else {
                ink::card()
            }
        })
        .cursor_pointer()
        .border_1()
        .border_color(move || {
            if selected() {
                ink::accent()
            } else {
                ink::line_strong()
            }
        })
        .overflow_hidden()
        .tooltip(hint(move || description(store, &target(store, id))))
        .on_press(move || store.activate(id))
        .child(view().h(px(5.)).bg(move || tag_color(active(store, id))))
        .child(
            view()
                .absolute()
                .w(px(4.))
                .h_full()
                .bg(move || if ns { ink::run() } else { ink::accent() })
                .opacity(0.55),
        )
        .child(if blank {
            row().justify_center().mt(px(3.)).child(
                view()
                    .h(px(10.))
                    .w(relative(0.28))
                    .max_w(px(125.))
                    .border_1()
                    .border_color(ink::line_strong),
            )
        } else {
            let mut sketch = column().gap(px(2.)).mt(px(2.)).ml(px(11.));
            for (line, width) in [65., 103., 48.].into_iter().enumerate() {
                sketch = sketch.child(
                    view()
                        .w(relative(if ns { 0.6 } else { 0.48 }))
                        .max_w(px(if ns { 500. } else { width }))
                        .h(px(1.5))
                        .bg(ink::muted)
                        .opacity(0.38)
                        .ml(relative(if ns {
                            if line == 1 { 0.12 } else { 0.07 }
                        } else {
                            0.
                        })),
                );
            }
            if ns {
                sketch.child(
                    view()
                        .absolute()
                        .bottom(px(1.))
                        .w_full()
                        .h(px(4.))
                        .bg(hex(0xfcf1ac)),
                )
            } else {
                sketch.child(
                    view()
                        .absolute()
                        .right(px(14.))
                        .bottom(px(1.))
                        .w(relative(0.35))
                        .max_w(px(96.))
                        .h(px(7.))
                        .border_1()
                        .border_color(ink::line),
                )
            }
        })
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
