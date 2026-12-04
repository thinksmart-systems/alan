//! Dedicated `Settings & Extensions` Hub (`⌘,`), keeping daily navigation calm
//! while exposing Quartermaster MCPs/Skills, Connections/Routing, Memory & Acoustics.

mod general;
mod mcp;
mod memory;
mod routing;
mod skills;

use nsh_core::prelude::*;

use crate::components::{
    BtnSize, Tone, body, button_sized, card, column, divider_h, divider_v, hexa, ink, kbd,
    list_row, modal_chassis, row, section,
};
use crate::state::{SettingsTab, Store};
use crate::tactile;

pub fn render(store: Store) -> View {
    let nav = column()
        .w(px(192.0))
        .flex_shrink(0.0)
        .p(px(10.0))
        .gap(px(4.0))
        .bg(ink::sidebar())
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
        .w(px(748.0))
        .h(px(590.0))
        .rounded(px(14.0))
        .overflow_hidden()
        .border_color(ink::line_strong())
        .shadow(modal_chassis())
        .child(
            row()
                .h(px(50.0))
                .px(px(16.0))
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
                .child(button_sized("Close", Tone::Quiet, BtnSize::Xs, move || {
                    store.settings_open.set(false)
                })),
        )
        .child(divider_h())
        .child(
            view()
                .flex()
                .flex_row()
                .flex_1()
                .min_h(px(0.0))
                .child(nav)
                .child(divider_v())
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
                .bg(hexa(0x1d1b1644))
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
    .flex_row()
    .items_center()
    .gap(px(8.0))
    .child(view().w(px(3.0)).h(px(16.0)).rounded(px(1.5)).bg(move || {
        if store.settings_tab.get() == tab {
            ink::klein()
        } else {
            ink::clear()
        }
    }))
    .child(
        body(label)
            .text_size(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || {
                if store.settings_tab.get() == tab {
                    ink::klein()
                } else {
                    ink::text()
                }
            }),
    )
}
