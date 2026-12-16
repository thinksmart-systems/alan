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
            .child(item("One column", "Full width", |s| {
                s.desktop.board.update(|b| b.retile(1))
            }))
            .child(item("Two columns", "Side by side", |s| {
                s.desktop.board.update(|b| b.retile(2))
            }))
            .child(item("Three columns", "Compact", |s| {
                s.desktop.board.update(|b| b.retile(3))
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
            })),
        _ => list
            .left(px(160.))
            .child(item("New Agent", "Start with a draft   ⌘N", |s| {
                s.new_view()
            }))
            .child(item("Open project…", "Choose a folder   ⌘O", |s| {
                s.pick_project()
            }))
            .child(item("Quick Chat", "Temporary scratchpad", |s| {
                s.open_scratchpad()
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
