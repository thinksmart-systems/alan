use super::{Target, instance, layout::Id, namespace};
use crate::{
    agent_bridge::ids,
    components::*,
    state::{StageTab, Store, preview},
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
fn project(store: Store, target: &Target) -> String {
    match target {
        Target::Agent(boot, agent) | Target::Record(boot, agent) => store
            .agent_project_label(boot, agent)
            .or_else(|| instance(store, boot).map(|i| i.label()))
            .unwrap_or_default(),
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
        Target::Agent(_, p) | Target::Record(_, p) => p.clone(),
        Target::Diff(_) => "/mnt/branch".into(),
        Target::Quartermaster => crate::quartermaster::PACKAGE_MOUNT_PATH.into(),
        Target::Memory => crate::memory::MEMORY_MOUNT_PATH.into(),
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
        if let Some(snap) = store.desktop.frames.with(|m| m.get(target)?.snap.clone()) {
            return snap.messages.clone();
        }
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
        Target::Agent(k, p) => super::feeds::input_title(&agent_messages(store, t))
            .or_else(|| store.agent_project_label(k, p))
            .unwrap_or_else(|| {
                if instance(store, k).is_some_and(|i| i.snap.root_known && i.snap.root_agent == *p)
                {
                    "Root Agent".into()
                } else {
                    "Alan Agent".into()
                }
            }),
        Target::Namespace(_) => "Files".into(),
        Target::Diff(_) => "Diff".into(),
        Target::Record(boot, p) => {
            let name = instance(store, boot).and_then(|i| {
                if i.snap.root_known && p == &i.snap.root_agent {
                    Some("Root".to_owned())
                } else {
                    store.peer_label(&i, p)
                }
            });
            name.map_or_else(|| format!("Tape · {p}"), |n| format!("Tape · {n}"))
        }
        Target::Project(_) => "Project".into(),
        Target::Blank(_) => "Draft".into(),
        Target::RestoringSlot(_) => "Session recovery".into(),
        Target::Monitor => "Agents Monitor".into(),
        Target::Welcome => "Welcome".into(),
        Target::Settings => "Settings".into(),
        Target::Quartermaster => "Quartermaster".into(),
        Target::Memory => "Memory".into(),
        Target::ExternalWindow(wid) => super::external_window::tile_title(wid),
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
    let title = topic(store, t);
    let project = project(store, t);
    let path = path(store, t);
    let mut label = format!("{title}   ·   {project}   {path}   {boot}");
    if matches!(t, Target::Agent(..)) {
        let status = store.desktop.frame_status(store, t);
        if !status.is_empty() {
            label.push_str(&format!("   ·   {status}"));
        }
    }
    label
}
pub(super) fn target(store: Store, id: Id) -> Target {
    store
        .desktop
        .board
        .with(|b| b.tile(id).map(|t| t.target.clone()).unwrap_or(Target::Home))
}
pub(super) fn active(store: Store, id: Id) -> bool {
    store.desktop.board.with(|b| b.active == Some(id))
}

/// True when this tile owns the live `canvas::render` surface.
/// Stays true when focus moves to a non-Agent tile (Settings, Diff, Namespace,
/// Welcome) so opening utility tiles never alters or unmounts the chat view.
pub(super) fn owns_canvas(store: Store, id: Id) -> bool {
    let t = target(store, id);
    matches!(t, Target::Agent(..) | Target::Project(_))
        && store.desktop.owner.with(|owner| *owner == t)
        && store
            .desktop
            .board
            .with(|b| b.tile(id).is_some_and(|t| !t.hidden))
        && super::scope::ScopeMatcher::for_store(store).matches(&t)
}

impl Store {
    // The user may be selecting text in a partially visible window.
    // Only shortcuts, titles and Dock jumps request a reveal.
    pub(super) fn activate_at_pointer(&self, id: Id) {
        if self.desktop.board.with_untracked(|b| b.active != Some(id)) {
            self.desktop.board.update(|b| b.select(id));
            self.activate_selected(false);
        }
    }

    /// Scrolling does not transfer keyboard focus. The first submission from an
    /// offscreen editor only brings that editor back, including behind a Files tile.
    pub(crate) fn composer_in_view(&self, blank: Option<Id>) -> bool {
        const NOTICE: &str = "Draft not sent. Review and submit again.";
        let d = self.desktop;
        let editor = untracked(|| {
            let scope = super::scope::ScopeMatcher::for_store(*self);
            d.board.with(|b| {
                if b.overview {
                    return None;
                }
                let in_scope = |t: &super::layout::Tile| scope.matches(&t.target);
                let tile = b.visible_where(in_scope).find(|t| match blank {
                    Some(id) => {
                        t.id == id && b.active == Some(id) && matches!(t.target, Target::Blank(_))
                    }
                    None => {
                        matches!(t.target, Target::Agent(..) | Target::Project(_))
                            && d.owner.with(|o| *o == t.target)
                            && owns_canvas(*self, t.id)
                    }
                })?;
                // Both editors are centered, even when the reading column is capped.
                let center = b.start_where(tile.id, in_scope) + b.width(tile) / 2.;
                let left = d.scroll_x.get();
                Some((tile.id, center >= left && center < left + b.viewport))
            })
        });
        let Some((id, visible)) = editor else {
            return false;
        };
        if !visible {
            self.activate(id);
            self.toast.set(Some((NOTICE.into(), false)));
        } else if matches!(self.toast.get_untracked(), Some((text, false)) if text == NOTICE) {
            self.toast.set(None);
        }
        visible
    }
}

pub(super) fn tag_button(label: impl Into<SharedString>, click: impl Fn() + 'static) -> View {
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
    let monitor = initial == Target::Monitor;
    let blank = matches!(initial, Target::Blank(_));
    let ns = matches!(initial, Target::Namespace(_));
    let standalone = matches!(
        initial,
        Target::Monitor
            | Target::RestoringSlot(_)
            | Target::Settings
            | Target::Quartermaster
            | Target::Memory
            | Target::ExternalWindow(_)
            | Target::Welcome
    );
    let diff = matches!(initial, Target::Diff(_) | Target::Record(..));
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
                        Target::Monitor => include_str!("../../assets/iconmcp/monitor.path"),
                        Target::Settings => include_str!("../../assets/iconmcp/settings.path"),
                        Target::Quartermaster => include_str!("../../assets/iconmcp/box.path"),
                        Target::Memory => include_str!("../../assets/iconmcp/memory-drawers.path"),
                        Target::ExternalWindow(_) => {
                            include_str!("../../assets/iconmcp/monitor.path")
                        }
                        Target::Namespace(_) => include_str!("../../assets/iconmcp/folder.path"),
                        Target::Record(..) => {
                            include_str!("../../assets/iconmcp/history.path")
                        }
                        Target::Diff(_) => {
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
                matches!(d.scope.get(), super::scope::MachineScope::All)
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
                        Target::Namespace(_) => {
                            namespace::file_title(&path(store, &target(store, id)))
                        }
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
    } else if let Target::ExternalWindow(ref wid) = initial {
        let app_label = super::external_window::tile_app_id(wid);
        bar = bar
            .child(view().w(px(1.)).h(px(14.)).bg(ink::line_strong))
            .child(mono_small(app_label).ml(px(5.)).text_color(ink::muted));
    } else if matches!(initial, Target::Quartermaster | Target::Memory) {
        let mount_tag = if initial == Target::Quartermaster {
            crate::quartermaster::PACKAGE_MOUNT_PATH
        } else {
            crate::memory::MEMORY_MOUNT_PATH
        };
        bar = bar
            .child(view().w(px(1.)).h(px(14.)).bg(ink::line_strong))
            .child(mono_small(mount_tag).ml(px(5.)).text_color(ink::muted));
    }
    if ns || is_agent_like {
        let mut stage_tabs = segmented_bar().h(px(26.)).rounded(px(7.)).ml(px(4.));
        if is_agent_like {
            stage_tabs = stage_tabs.agent_presence_target(ids::STAGE_TAB);
            for (label, tab) in [
                ("Chat", StageTab::Conversation),
                ("Tape ↗", StageTab::Tape),
                ("Context", StageTab::Context),
                ("Usage", StageTab::Usage),
            ] {
                let selected = move || super::presentation::stage(store, &target(store, id)) == tab;
                stage_tabs = stage_tabs.child(tag_tab(label, selected, move || {
                    if tab == StageTab::Tape
                        && let Target::Agent(key, path) = target(store, id)
                    {
                        store.activate(id);
                        store.inspect_tape(&key, &path);
                        return;
                    }
                    store.activate_tab(id, tab);
                    if tab == StageTab::Context
                        && let Some(p) = store.focused_project()
                    {
                        store.refresh_project_inbox(p.canonical_root_path);
                    } else if tab == StageTab::Usage {
                        store.refresh_quotas_if_stale(crate::model::QUOTA_SWR_STALE_SECS);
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
    if matches!(initial, Target::Record(..)) {
        bar = bar.child(super::records::controls(store, id));
    }
    let leading = bar;
    let chrome = crate::platform_chrome::PlatformChrome::current();
    let bar = group(1).gap(px(1.)).pl(px(7.)).pr(px(4.));
    let trailing = bar
        .child(super::monitor::controls(store, id, monitor))
        .child(
            tag_button(
                chrome.hint_with_shortcut("Toggle full width", &chrome.shift_mod_key("F")),
                move || store.toggle_width(id),
            )
            .child(each(
                move || {
                    vec![
                        d.board
                            .with(|b| b.tile(id).is_some_and(|t| t.restore_left.is_some())),
                    ]
                },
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
            )),
        )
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
            f32::from(
                initial == Target::Monitor
                    || active(store, id)
                    || d.look().always_show_controls
                    || hover.get(),
            )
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
fn tile(store: Store, id: Id, drag: Stored<Option<super::layout::Resize>>) -> View {
    let d = store.desktop;
    let mut content = column()
        .gap(px(0.))
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .overflow_hidden();
    if target(store, id) == Target::Monitor {
        content = content.child(super::island::monitor_content(store, id));
    } else if let Target::Blank(_) = target(store, id) {
        content = content.child(super::blank::render(store, id));
    } else if let Target::RestoringSlot(slot) = target(store, id) {
        content = content.child(crate::session_restore::render_restoring_tile(store, slot));
    } else if let Target::Record(boot, path) = target(store, id) {
        content = content.child(super::records::render(store, id, boot, path));
    } else if let Target::Diff(key) = target(store, id) {
        content = content.child(crate::changes_view::render(store, id, key));
    } else if let Target::Namespace(key) = target(store, id) {
        content = content.child(namespace::render(store, id, key));
    } else if target(store, id) == Target::Welcome {
        content = content.child(super::welcome::render(store, id));
    } else if target(store, id) == Target::Quartermaster {
        content = content.child(crate::quartermaster::render(store));
    } else if target(store, id) == Target::Memory {
        content = content.child(crate::memory::render(store));
    } else if let Target::ExternalWindow(wid) = target(store, id) {
        content = content.child(super::external_window::render(store, id, wid));
    } else if target(store, id) == Target::Settings {
        content = content.child(
            row()
                .items_stretch()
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
        content = super::presentation::agent_tile(store, id, content);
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
        .child(super::point::quote::area(store, id, content))
        .child(
            view()
                .absolute()
                .right(px(0.))
                .top(px(0.))
                .w(px(5.))
                .h_full()
                .cursor(Cursor::ColResize)
                .hover(|s| s.bg(ink::accent()))
                .on_pan_start(move |ev: &PanEvent| {
                    let m = super::scope::ScopeMatcher::for_store_untracked(store);
                    drag.replace(d.board.with_untracked(|b| {
                        b.begin_resize(id, ev.origin.x.0, |t| m.matches(&t.target))
                    }));
                })
                .on_pan_end(move |ev: &PanEvent| {
                    if let Some(start) = drag.replace(None) {
                        d.board.update(|b| {
                            start.apply(b, (!ev.cancelled).then_some(ev.translation.x.0))
                        });
                    }
                }),
        )
}

pub(crate) fn render(store: Store) -> View {
    let d = store.desktop;
    let belt = element_ref();
    let resizing = stored(None::<super::layout::Resize>);
    let x = d.scroll_x;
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
        if let Some(offset) = d.scroll_request.replace(None) {
            jump(offset);
            return;
        }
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
        .on_mouse_move(move |ev: &nsh_core::MouseEvent| {
            if let Some(start) = resizing.get()
                && ev.pressed_button.is_some()
            {
                d.board
                    .update(|b| start.apply(b, Some(ev.page_position.x.0 - start.origin)));
            }
        })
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
                // Empty filters remove the belt. A reveal while it is absent
                // has already positioned the Dock. Restore that same offset.
                .on_layout(move |_: &Bounds<Points>| {
                    belt.scroll_to(point(px(x.get_untracked()), px(0.)), false);
                })
                .flex_1()
                .min_w(px(0.))
                .on_scroll(move |e: &ScrollEvent| x.set(e.offset.x.0))
                .child(
                    view()
                        .flex()
                        .flex_row()
                        .h_full()
                        .py(gap)
                        .px(move || {
                            let m = super::scope::ScopeMatcher::for_store(store);
                            px(d.board.with(|b| b.inset(|t| m.matches(&t.target))))
                        })
                        .gap(gap)
                        .child(each(
                            list,
                            |key| *key,
                            move |v, _| tile(store, v.get().0, resizing),
                        )),
                )
        }))
        .child(when(
            move || !d.board.with(|b| b.overview) && !available(),
            move || {
                when(
                    move || !matches!(d.scope.get(), super::scope::MachineScope::All),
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
            move |v, _| super::mini::mini(store, v.get().0, map, false),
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
            move |v, _| super::mini::mini(store, v.get(), map, true),
        ))
        .child(dock_btn(
            "Show or restore desktop",
            "0",
            include_str!("../../assets/iconmcp/monitor.path"),
            |s| s.toggle_desktop(),
        ));
    super::point::region::desktop(store, workspace, dock).child(when(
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
