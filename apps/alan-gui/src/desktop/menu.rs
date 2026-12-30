use super::update_popover::{update_pill, update_popover};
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
    if name == "Update" {
        return view()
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
            .child(update_popover(store).absolute().top(px(6.)).right(px(14.)));
    }
    let env = store.new_environment();
    let bound = env
        .as_ref()
        .is_ok_and(|e| !matches!(e, Environment::Home(_)));
    let project = match env.as_ref().ok() {
        Some(Environment::Boot(k)) => instance(store, k).and_then(|i| i.project_name),
        Some(e @ Environment::Project(..)) => Some(super::blank::label(store, e)),
        Some(Environment::Home(_)) | None => None,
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
    let list = list
        .rounded(px(R_MD))
        .left(move || px(((store.window_width.get() - 252.) / 2.).max(0.)));
    let list = match name {
        "Window" => list
            .child(item("Previous window", chrome.alt_key("["), |s| s.step(-1)))
            .child(item("Next window", chrome.alt_key("]"), |s| s.step(1)))
            .child(item("Fit windows", String::new(), |s| {
                let m = super::scope::ScopeMatcher::for_store_untracked(s);
                s.desktop
                    .board
                    .update(|b| b.retile(|t| m.matches(&t.target)))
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
            .child(item(
                "Select a window or area…",
                chrome.shift_mod_key("R"),
                super::point::open,
            ))
            .child(item("Quick Open", chrome.mod_key("K"), |s| s.quick("")))
            .child(item("Agents Monitor", String::new(), |s| {
                s.open_agents_monitor()
            }))
            .child(item("Quartermaster", "/mnt/package".into(), |s| {
                s.open_quartermaster()
            }))
            .child(item("Memory", "/mnt/mem".into(), |s| s.open_memory()))
            .child(item("Files", chrome.shift_mod_key("B"), |s| {
                s.browse_active("/")
            }))
            .child(item("Session history", String::new(), |s| {
                s.browse_active(namespace::HISTORY)
            }))
            .child(
                row()
                    .gap(px(12.))
                    .px(px(11.))
                    .h(px(30.))
                    .rounded(px(R_SM))
                    .cursor_pointer()
                    .hover(|s| s.bg(ink::accent_wash()))
                    .on_press(move || {
                        d.menu.set(Some("Window"));
                        d.reveal.update(|n| *n += 1);
                    })
                    .child(body("Window").flex_1().min_w(px(0.)).truncate())
                    .child(symbol_sized(
                        include_str!("../../assets/iconmcp/chevron-right.path"),
                        13.,
                        ink::muted,
                    )),
            )
            .child(divider_h())
            .child(item("Cycle appearance", chrome.shift_mod_key("L"), |s| {
                s.cycle_theme()
            }))
            .child(item("Welcome to Alan", String::new(), |s| {
                s.open_tile(Target::Welcome, false)
            }))
            .child(item("Check for Updates", String::new(), |s| {
                s.open_update_popover();
                s.start_update_check(false);
            }))
            .child(item("Workstation…", String::new(), |s| {
                s.open_settings_tab(crate::state::SettingsTab::Workstation);
            }))
            .child(item("Companion…", String::new(), |s| {
                s.open_settings_tab(crate::state::SettingsTab::Companion);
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
    let settings_btn = row()
        .w(px(29.))
        .h(px(28.))
        .flex_shrink_0()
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
        ));
    let clock_view = when(
        move || store.window_width.get() > 620.,
        move || {
            view().flex_shrink_0().child(
                text(move || clock.get())
                    .text_size(px(ts::BODY))
                    .tabular_nums()
                    .text_color(move || d.on_frame()),
            )
        },
    );
    row()
        .relative()
        .h(px(chrome.bar_height))
        .w_full()
        .flex_shrink_0()
        .gap(px(8.))
        .bg(move || d.frame())
        .child(
            row()
                .flex_1()
                .min_w(px(0.))
                .h_full()
                .gap(px(0.))
                .child(
                    view()
                        .w(monitor_left)
                        .flex_shrink_0()
                        .h_full()
                        .window_drag(true),
                )
                .child(super::scope::switcher_capsule(store, d.scope, d.scope_open))
                .child(view().flex_1().min_w(px(0.)).h_full().window_drag(true)),
        )
        .child(super::island::bar_island(store))
        .child(
            row()
                .flex_1()
                .min_w(px(0.))
                .h_full()
                .gap(px(0.))
                .child(view().flex_1().min_w(px(0.)).h_full().window_drag(true))
                .child(
                    row()
                        .h_full()
                        .flex_shrink_0()
                        .gap(px(8.))
                        .child(crate::browser::viewport::render_top_bar_pills(store))
                        .child(crate::settings::companion::render_top_bar_pill(store))
                        .child(update_pill(store))
                        .child(settings_btn)
                        .child(clock_view),
                )
                .child(
                    view()
                        .w(bar_right)
                        .flex_shrink_0()
                        .h_full()
                        .window_drag(true),
                ),
        )
}
