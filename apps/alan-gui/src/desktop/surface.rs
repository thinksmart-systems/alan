use super::{Target, instance, layout::Id, namespace};
use crate::{
    agent_bridge::ids,
    canvas,
    components::*,
    model::Role,
    state::{Link, StageTab, Store, preview},
};
use nsh_core::{
    element::{PanEvent, ScrollEvent},
    prelude::*,
};
use nsh_ui_sdk::AgentViewExt;

pub(super) fn tag_color(active: bool) -> Hsla {
    match (is_dark(), active) {
        (false, true) => hex(0xf7f8fb),
        (false, false) => hex(0xffffff),
        (true, true) => hex(0x1c2028),
        (true, false) => hex(0x16191e),
    }
}
fn desk() -> Hsla {
    hex(if is_dark() { 0x0c0e11 } else { 0xe6e9ef })
}
pub(crate) fn hint(label: impl IntoReactive<SharedString>) -> View {
    view()
        .bg(ink::text)
        .rounded(px(R_SM))
        .px(px(10.))
        .py(px(6.))
        .shadow(floating())
        .child(styled(label, ts::SMALL, 17., ink::card))
}
const TILE_RADIUS: f32 = 10.0;

fn scroll_edge_overlay(
    active: Memo<bool>,
    d: super::Desktop,
    offset_x: f32,
    radius: impl Fn() -> f32 + Copy + 'static,
) -> impl IntoElement {
    when(
        move || active.get(),
        move || {
            crate::tactile::overlay_r(radius, move || {
                crate::tactile::scroll_edge(d.look().klein, offset_x)
            })
        },
    )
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
    match target {
        Target::Blank(env) => super::blank::label(store, env),
        Target::Project(key) => store.projects.with(|p| {
            p.iter()
                .find(|p| &p.project_key == key)
                .map_or_else(String::new, |p| p.display_name())
        }),
        t => t.boot().map_or_else(
            || "Alan".into(),
            |k| instance(store, k).map_or_else(String::new, |i| i.label()),
        ),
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
        Target::Namespace(_) => "Files".into(),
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
    let m = super::scope::ScopeMatcher::for_store(store);
    matches!(t, Target::Agent(..) | Target::Project(_))
        && store.desktop.owner.with(|o| *o == t)
        && store.desktop.board.with(|b| {
            let active_same = b
                .active
                .and_then(|aid| b.tile(aid))
                .is_some_and(|at| at.target == t);
            !active_same
                && b.visible_where(|tile| m.matches(&tile.target))
                    .find(|tile| tile.target == t)
                    .is_some_and(|first| first.id == id)
        })
}

fn tag_button(label: impl Into<SharedString>, click: impl Fn() + 'static) -> View {
    let label: SharedString = label.into();
    view()
        .p(px(6.))
        .rounded(px(R_SM))
        .cursor_pointer()
        .hover(|s| s.bg(ink::select()))
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(label.clone())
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
                .w(px(26.))
                .ml(px(3.))
                .h(px(26.))
                .rounded(px(R_SM))
                .justify_center()
                .flex_shrink_0()
                .hover(|s| s.bg(ink::select()))
                .cursor_pointer()
                .tooltip(hint("Drag to reorder"))
                .on_press(move || store.activate(id))
                .on_pan_end(move |ev: &PanEvent| {
                    if !ev.cancelled {
                        let m = super::scope::ScopeMatcher::for_store_untracked(store);
                        d.board.update(|b| {
                            b.move_by_where(id, ev.translation.x.0, |t| m.matches(&t.target))
                        });
                        store.activate(id);
                    }
                })
                .child(symbol(
                    match initial {
                        Target::Settings => include_str!("../../assets/iconmcp/settings.path"),
                        Target::Namespace(_) | Target::Diff(_) => {
                            include_str!("../../assets/iconmcp/file-code.path")
                        }
                        _ => include_str!("../../assets/iconmcp/message.path"),
                    },
                    move || {
                        if active(store, id) {
                            ink::accent()
                        } else {
                            ink::muted()
                        }
                    },
                )),
        )
        .child(when(
            move || {
                matches!(d.scope.get(), super::scope::NamespaceScope::All)
                    && super::scope::host_badge_for_target(store, &target(store, id)).is_some()
            },
            move || {
                tag_toned(
                    move || {
                        super::scope::host_badge_for_target(store, &target(store, id))
                            .unwrap_or_default()
                    },
                    ink::accent,
                    ink::accent_wash,
                )
            },
        ))
        .child(
            view()
                .mr(px(3.))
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
                            .unwrap_or("Files")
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
        );
    if blank {
        bar = bar
            .child(view().w(px(1.)).h(px(14.)).bg(ink::line_strong))
            .child(small("Draft").ml(px(5.)).text_color(ink::muted));
    }
    if ns || is_agent_like {
        let mut stage_tabs = segmented_bar().h(px(26.)).rounded(px(7.)).ml(px(4.));
        if is_agent_like {
            stage_tabs = stage_tabs.agent_presence_target(ids::STAGE_TAB);
            for (label, tab) in [
                ("Chat", StageTab::Conversation),
                ("Tape", StageTab::Tape),
                ("Context", StageTab::Context),
                ("Usage", StageTab::Usage),
            ] {
                let selected = move || owns_canvas(store, id) && store.stage_tab.get() == tab;
                stage_tabs = stage_tabs.child(tag_tab(label, selected, move || {
                    store.activate_tab(id, tab);
                    if tab == StageTab::Context
                        && let Some(p) = store.focused_project()
                    {
                        store.refresh_project_inbox(p.canonical_root_path);
                    }
                }));
            }
        } else {
            for (secondary, label) in [(false, "Files"), (true, "History")] {
                let selected =
                    move || (path(store, &target(store, id)) == namespace::HISTORY) == secondary;
                stage_tabs = stage_tabs.child(tag_tab(label, selected, move || {
                    if selected() {
                        store.activate(id);
                    } else if let Target::Namespace(k) = target(store, id) {
                        store.browse_from(
                            Some(id),
                            k,
                            if secondary { namespace::HISTORY } else { "/" }.into(),
                        );
                    }
                }));
            }
        }
        bar = bar.child(stage_tabs);
    }
    let leading = bar;
    let chrome = crate::platform_chrome::PlatformChrome::current();
    let bar = group(1).gap(px(1.)).pl(px(7.)).pr(px(4.));
    let trailing = bar
        .child(when(
            move || store.scoped_has_multiple(),
            move || {
                tag_button(
                    chrome.hint_with_shortcut("Toggle full width", &chrome.shift_mod_key("F")),
                    move || store.toggle_width(id),
                )
                .child(each(
                    move || vec![d.board.with(|b| b.tile(id).is_some_and(|t| t.zoom))],
                    |z| *z,
                    |z, _| {
                        symbol(
                            if z.get() {
                                include_str!("../../assets/iconmcp/split-editor.path")
                            } else {
                                include_str!("../../assets/iconmcp/unfold-horizontal.path")
                            },
                            ink::muted,
                        )
                    },
                ))
            },
        ))
        .child(
            tag_button(
                if is_agent_like {
                    chrome.hint_with_shortcut(
                        "Close view · Agent keeps running",
                        &chrome.shift_mod_key("W"),
                    )
                } else {
                    chrome.hint_with_shortcut("Close view", &chrome.shift_mod_key("W"))
                },
                move || store.close_view(id),
            )
            .child(symbol(
                include_str!("../../assets/iconmcp/close.path"),
                ink::muted,
            )),
        );
    let hover = signal(false);
    row()
        .on_mouse_enter(move |_: &nsh_core::element::MouseEvent| hover.set(true))
        .on_mouse_leave(move |_: &nsh_core::element::MouseEvent| hover.set(false))
        .h(move || px(d.tag_height()))
        .flex_shrink_0()
        .gap(px(0.))
        .bg(move || tag_color(active(store, id)))
        .child(leading)
        .child(view().flex_1())
        .child(trailing.opacity(move || {
            f32::from(active(store, id) || d.look().always_show_controls || hover.get())
        }))
}
fn tag_tab(
    label: &'static str,
    selected: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> View {
    segment_view(label, selected)
        .h(px(21.))
        .px(px(8.))
        .rounded(px(5.))
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(label)
        .on_press(on_press)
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
            row()
                .gap(px(0.))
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
                    column()
                        .gap(px(0.))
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
        .w(move || px(store.scoped_width(id)))
        .overflow_hidden()
        .border_1()
        .border_color(ink::line)
        .rounded(px(TILE_RADIUS))
        .bg(move || {
            if matches!(target(store, id), Target::Namespace(_)) {
                ink::card()
            } else {
                ink::window()
            }
        })
        .child(tag(store, id))
        .child(divider_h())
        .child(content)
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
                        let m = super::scope::ScopeMatcher::for_store_untracked(store);
                        d.board.update(|b| {
                            b.resize_where(id, ev.translation.x.0, |t| m.matches(&t.target))
                        });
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
        let extent = store.scoped_extent(false);
        let offset = d
            .board
            .with_untracked(|b| value.clamp(0., extent - b.viewport));
        x.set(offset);
        belt.scroll_to(point(px(offset), px(0.)), false);
    };
    effect(move || {
        d.reveal.get();
        d.scope.get();
        let m = super::scope::ScopeMatcher::for_store_untracked(store);
        let next = d.board.with_untracked(|b| {
            b.active.map_or(0., |id| {
                b.reveal_where(id, x.get_untracked(), |t| m.matches(&t.target))
            })
        });
        jump(next);
    });
    let available = move || {
        let m = super::scope::ScopeMatcher::for_store(store);
        d.board.with(|b| {
            !b.overview
                && (m.is_filtered() || b.active.is_some())
                && b.visible_where(|t| m.matches(&t.target)).next().is_some()
        })
    };
    let gap = move || px(d.board.with(|b| b.gap()));
    let list = move || {
        let m = super::scope::ScopeMatcher::for_store(store);
        d.board.with(|b| {
            b.visible_where(|t| m.matches(&t.target))
                .map(|t| (t.id, matches!(t.target, Target::Blank(_)), t.starting))
                .collect::<Vec<_>>()
        })
    };
    let scrolled_left = computed(move || available() && x.get() > 1.0);
    let scrolled_right = computed(move || {
        available()
            && (store.scoped_extent(true) - d.board.with(|b| b.viewport)).max(0.0) - x.get() > 1.0
    });
    let ws_radius = move || TILE_RADIUS + d.board.with(|b| b.gap());
    let workspace = column()
        .relative()
        .mx(px(6.))
        .rounded(move || px(ws_radius()))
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
                .scrollbar(nsh_core::ScrollbarSetting::Hidden)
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
            move || !d.board.with(|b| b.overview) && !available(),
            move || {
                when(
                    move || !matches!(d.scope.get(), super::scope::NamespaceScope::All),
                    move || super::scope::empty_scope_banner(store, d.scope),
                )
                .otherwise(move || {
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
                                .child(super::blank::rabbit().w(px(136.)).h(px(136.)))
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
                })
            },
        ))
        .child(scroll_edge_overlay(scrolled_left, d, 12., ws_radius))
        .child(scroll_edge_overlay(scrolled_right, d, -12., ws_radius))
        .child(crate::tactile::overlay_r(ws_radius, move || {
            crate::tactile::workspace_inset(d.look().klein)
        }));
    let drag = signal(None::<(f32, f32)>);
    let scrub = move |start: f32, dx: f32| {
        jump(start + dx / map.get_untracked() * store.scoped_extent(false));
    };
    let viewport = computed(move || {
        let m = super::scope::ScopeMatcher::for_store(store);
        d.board.with(|b| {
            b.dock_viewport_where(x.get(), map.get(), m.is_filtered(), |t| {
                m.matches(&t.target)
            })
        })
    });
    let axis = row()
        .relative()
        .gap(px(0.))
        .h(px(30.))
        .rounded(px(9.))
        .flex_1()
        .bg(move || {
            if d.look().klein {
                d.frame_hover()
            } else {
                ink::well()
            }
        })
        .overflow_hidden()
        .child(when(
            move || !d.look().klein,
            || crate::tactile::overlay(9., crate::tactile::well),
        ))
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
                scrub(start, ev.translation.x.0);
            }
            drag.set(None);
        })
        .on_mouse_move(move |ev: &nsh_core::MouseEvent| {
            if let Some((origin, start)) = drag.get_untracked()
                && ev.pressed_button.is_some()
            {
                scrub(start, ev.page_position.x.0 - origin);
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
                .left(move || px(viewport.get().unwrap_or_default().0))
                .w(move || px(viewport.get().unwrap_or_default().1))
                .border(px(1.5))
                .rounded(px(9.))
                .bg(move || match viewport.get() {
                    Some((_, w)) if w < map.get() - 0.5 => {
                        let held = drag.get().is_some();
                        if d.look().klein {
                            hexa(if held { 0xffffff2b } else { 0xffffff11 })
                        } else if held {
                            ink::accent_wash()
                        } else {
                            ink::hover()
                        }
                    }
                    _ => ink::clear(),
                })
                .border_color(
                    move || match (viewport.get().is_some(), d.look().klein, is_dark()) {
                        (false, _, _) => ink::clear(),
                        (true, true, _) => hex(0xffffff),
                        (true, false, true) => hex(0x91b1ff),
                        (true, false, false) => hex(0x4067c4),
                    },
                )
                .pointer_events(PointerEvents::None),
        );
    let chrome = crate::platform_chrome::PlatformChrome::current();
    let dock_btn = move |label: &'static str, key: &str, icon: &'static str, press: fn(Store)| {
        row()
            .w(px(34.))
            .h(px(32.))
            .rounded(px(7.))
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(d.frame_hover()))
            .accessible(true)
            .role(AccessibilityRole::Button)
            .label(label)
            .tooltip(hint(chrome.hint_with_shortcut(label, &chrome.mod_key(key))))
            .on_press(move || press(store))
            .child(symbol(icon, move || d.on_frame()))
    };
    let dock = row()
        .h(px(40.))
        .flex_shrink_0()
        .px(px(4.))
        .gap(px(4.))
        .child(
            dock_btn(
                "Quick Open",
                "K",
                include_str!("../../assets/iconmcp/search.path"),
                |s| s.quick(""),
            )
            .agent_presence_target(ids::PALETTE_OPEN),
        )
        .child(axis)
        .child(each(
            move || {
                let m = super::scope::ScopeMatcher::for_store(store);
                d.board.with(|b| {
                    b.tiles
                        .iter()
                        .filter(|t| t.hidden && m.matches(&t.target))
                        .map(|t| t.id)
                        .collect::<Vec<_>>()
                })
            },
            |id: &Id| *id,
            move |v, _| mini(store, v.get(), map, true),
        ))
        .child(dock_btn(
            "Show or restore desktop",
            "0",
            include_str!("../../assets/iconmcp/monitor.path"),
            |s| s.toggle_desktop(),
        ));
    column()
        .flex_1()
        .min_w(px(0.))
        .gap(px(0.))
        .relative()
        .bg(move || d.frame())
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
    let ns = matches!(target(store, id), Target::Namespace(_));
    let blank = matches!(target(store, id), Target::Blank(_));
    let selected = move || active(store, id) && store.scoped_has_multiple();
    let mut panel = column()
        .rounded(px(5.))
        .h(px(22.))
        .gap(px(0.))
        .bg(move || {
            if selected() {
                hex(if is_dark() { 0x253551 } else { 0xdce6fd })
            } else {
                ink::sidebar()
            }
        })
        .cursor_pointer()
        .border_1()
        .border_color(ink::line)
        .overflow_hidden()
        .tooltip(hint(move || description(store, &target(store, id))))
        .on_press(move || store.activate(id))
        .child(view().h(px(3.)).bg(ink::hover))
        .child(if matches!(target(store, id), Target::Settings) {
            row().justify_center().gap(px(3.)).mt(px(4.)).children(
                [0xb9c1cf, 0x274fb7, 0x303540].map(|c| {
                    view()
                        .w(relative(0.11))
                        .max_w(px(16.))
                        .h(px(8.))
                        .rounded(px(2.))
                        .bg(hex(c))
                }),
            )
        } else if blank {
            row().justify_center().mt(px(3.)).child(
                view()
                    .h(px(10.))
                    .w(relative(0.28))
                    .max_w(px(125.))
                    .rounded(px(3.))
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
            let bar = view().absolute().bottom(px(1.));
            sketch.child(if ns {
                bar.w_full().h(px(4.)).bg(ink::accent_border())
            } else {
                bar.right(px(14.))
                    .w(relative(0.35))
                    .max_w(px(96.))
                    .h(px(7.))
                    .border_1()
                    .border_color(ink::line)
            })
        })
        .child(
            view()
                .absolute()
                .bottom(px(4.))
                .right(px(5.))
                .w(px(5.))
                .rounded(px(2.5))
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
            .left(move || px(store.scoped_dock_rect(id, map.get()).0))
            .w(move || px(store.scoped_dock_rect(id, map.get()).1));
    }
    panel
}
