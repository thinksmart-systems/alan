//! Native NSH root for the fixture-only Alan workbench.

mod canvas;
mod components;
mod inspector;
mod navigation;
mod palette;
mod projection;

use components::{column, control, heading, label};
use navigation::Section;
use nsh_base::theme;
use nsh_core::element::desktop::window;
use nsh_core::prelude::*;
use projection::Focus;

/// Bundle identifier shared by the desktop launchers.
pub const APP_ID: &str = "systems.thinksmart.alan";

#[native_module("alan/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

/// Mounts the three-zone workbench with local-only navigation and disclosure state.
#[component]
pub fn App() -> impl IntoElement {
    let section = signal(Section::default());
    let focus = signal(Focus::Root);
    let xray_open = signal(false);
    let palette_open = signal(false);
    let attach_open = signal(false);

    on_key("mod+k", move |_| palette_open.update(|open| *open = !*open));
    on_key("escape", move |_| palette_open.set(false));

    window()
        .id("main")
        .title("Alan")
        .default_size(size(px(1100.0), px(760.0)))
        .content(move || {
            column()
                .flex_1()
                .p_4()
                .bg(move || theme().background)
                .text_color(move || theme().foreground)
                .child(
                    view()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .child(heading("Alan"))
                        .child(
                            view()
                                .flex_1()
                                .child(label("v0.1 · Fixture preview · Read-only")),
                        )
                        .child(control("Commands · ⌘K", move || {
                            palette_open.update(|open| *open = !*open);
                        }))
                        .child(control(
                            move || {
                                if xray_open.get() {
                                    "Hide X-Ray"
                                } else {
                                    "Show X-Ray"
                                }
                            },
                            move || xray_open.update(|open| *open = !*open),
                        )),
                )
                .child(dynamic(move || {
                    if palette_open.get() {
                        palette::render(section, palette_open, xray_open, attach_open)
                    } else {
                        column()
                    }
                }))
                .child(
                    view()
                        .flex()
                        .flex_1()
                        .min_h(px(0.0))
                        .flex_row()
                        .gap(px(16.0))
                        .child(navigation::render(section))
                        .child(
                            scroll()
                                .flex_1()
                                .min_w(px(0.0))
                                .min_h(px(0.0))
                                .child(canvas::render(section, focus, attach_open)),
                        )
                        .child(dynamic(move || {
                            if xray_open.get() {
                                inspector::render()
                            } else {
                                view()
                            }
                        })),
                )
        })
}
