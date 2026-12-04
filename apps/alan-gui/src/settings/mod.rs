//! Dedicated `Settings & Extensions` Hub (`⌘,`), keeping daily navigation calm
//! while exposing Quartermaster MCPs/Skills, Connections/Routing, Memory & Acoustics.

mod general;
mod mcp;
mod memory;
mod routing;
mod skills;

use nsh_core::prelude::*;

use crate::components::{
    Tone, body, button, card, column, floating, hexa, ink, kbd, list_row, row, section,
};
use crate::state::{SettingsTab, Store};
use crate::tactile;

pub fn render(store: Store) -> View {
    let nav = column()
        .w(px(196.0))
        .flex_shrink(0.0)
        .p(px(10.0))
        .gap(px(4.0))
        .bg(ink::sidebar())
        .border_r_1()
        .border_color(ink::line())
        .child(nav_item(store, "MCP Servers", SettingsTab::Mcp))
        .child(nav_item(
            store,
            "Connections & Routing",
            SettingsTab::Routing,
        ))
        .child(nav_item(store, "Skills & Packages", SettingsTab::Skills))
        .child(nav_item(store, "Memory Stores", SettingsTab::Memory))
        .child(nav_item(store, "General & Sound", SettingsTab::General));

    let content = view()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(when(
            move || store.settings_tab.get() == SettingsTab::Mcp,
            move || mcp::render(store),
        ))
        .child(when(
            move || store.settings_tab.get() == SettingsTab::Routing,
            move || routing::render(store),
        ))
        .child(when(
            move || store.settings_tab.get() == SettingsTab::Skills,
            move || skills::render(store),
        ))
        .child(when(
            move || store.settings_tab.get() == SettingsTab::Memory,
            move || memory::render(store),
        ))
        .child(when(
            move || store.settings_tab.get() == SettingsTab::General,
            move || general::render(store),
        ));

    let sheet = card()
        .w(px(820.0))
        .h(px(590.0))
        .rounded(px(14.0))
        .border_color(ink::line_strong())
        .shadow(floating())
        .child(
            row()
                .h(px(48.0))
                .px(px(16.0))
                .border_b_1()
                .border_color(ink::line())
                .child(section("Settings & Extensions"))
                .child(view().flex_1())
                .child(when(
                    move || store.cli_busy.get(),
                    || {
                        view()
                            .mr(px(8.0))
                            .child(crate::components::caption("running alan…"))
                    },
                ))
                .child(kbd("Esc"))
                .child(view().w(px(8.0)))
                .child(button("Close", Tone::Quiet, move || {
                    store.settings_open.set(false)
                })),
        )
        .child(
            view()
                .flex()
                .flex_row()
                .flex_1()
                .min_h(px(0.0))
                .child(nav)
                .child(content),
        );

    view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h_full()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(56.0))
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .w_full()
                .h_full()
                .bg(hexa(0x1d1b1636))
                .on_press(move || store.settings_open.set(false)),
        )
        .child(tactile::reveal(
            sheet,
            0.0,
            -6.0,
            Some(0.97),
            tactile::PALETTE_MS,
            false,
        ))
}

fn nav_item(store: Store, label: &'static str, tab: SettingsTab) -> View {
    list_row(
        move || store.settings_tab.get() == tab,
        move || store.open_settings_tab(tab),
    )
    .child(body(label).text_size(px(13.0)))
}
