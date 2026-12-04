//! Dedicated full-page `Settings & Extensions` view (`⌘,`), keeping the
//! main workbench airy and unboxed with its own grouped sidebar and spacious
//! archival-paper pages.

mod general;
mod mcp;
mod memory;
mod routing;
mod skills;

use nsh_core::prelude::*;

use crate::cli_bridge::{BindingState, PackageEntry};
use crate::components::{
    BtnSize, MONO, Tone, apply_font, body, button_sized, caption, chrome_font, column, divider_h,
    divider_h_inset, indicator_accent, ink, kbd, list_row, path, row, section, segment_pill, small,
};
use crate::state::{SettingsTab, Store};
use crate::tactile::{self, Click, play};

/// Left navigation rail shown when `settings_open` is active (matches the
/// workspace sidebar's exact `216px` width for a zero-jump transition).
pub fn render_rail(store: Store) -> View {
    column()
        .relative()
        .overflow_hidden()
        .w(px(220.0))
        .flex_shrink(0.0)
        .gap(px(12.0))
        .px(px(10.0))
        .pt(px(10.0))
        .pb(px(10.0))
        .bg(ink::sidebar())
        .child(crate::desk::panel_layer())
        .child(
            list_row(|| false, move || store.settings_open.set(false))
                .flex_row()
                .items_center()
                .px(px(10.0))
                .py(px(7.0))
                .child(
                    text("←")
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ink::klein()),
                )
                .child(
                    body("Back to workspace")
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM),
                )
                .child(view().flex_1())
                .child(kbd("Esc")),
        )
        .child(divider_h_inset())
        .child(
            column()
                .gap(px(4.0))
                .child(view().px(px(6.0)).child(section("Extensions")))
                .child(nav_item(store, "MCP Servers", SettingsTab::Mcp))
                .child(nav_item(store, "Skills & Packages", SettingsTab::Skills)),
        )
        .child(
            column()
                .gap(px(4.0))
                .child(view().px(px(6.0)).child(section("Runtime & State")))
                .child(nav_item(
                    store,
                    "Connections & Routing",
                    SettingsTab::Routing,
                ))
                .child(nav_item(store, "Memory Stores", SettingsTab::Memory)),
        )
        .child(
            column()
                .gap(px(4.0))
                .child(view().px(px(6.0)).child(section("Preferences")))
                .child(nav_item(store, "General & Sound", SettingsTab::General)),
        )
        .child(view().flex_1())
        .child(divider_h_inset())
        .child(
            row()
                .px(px(8.0))
                .child(
                    text("⌘, toggle · Esc back")
                        .font_family(MONO)
                        .text_size(px(10.5))
                        .text_color(ink::faint()),
                )
                .child(view().flex_1())
                .child(when(
                    move || store.cli_busy.get(),
                    || caption("syncing…").text_color(ink::klein()),
                )),
        )
}

/// Main archival-paper stage for the active Settings page.
pub fn render_page(store: Store) -> View {
    let stage = view()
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
    tactile::reveal(stage, 0.0, 6.0, None, tactile::CARD_MS, false)
}

fn nav_item(store: Store, label: &'static str, tab: SettingsTab) -> View {
    view()
        .relative()
        .rounded(px(6.0))
        .px(px(10.0))
        .py(px(7.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .on_press(move || {
            play(Click::Toggle);
            store.open_settings_tab(tab);
        })
        .child(when(
            move || store.settings_tab.get() == tab,
            || {
                view()
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .w_full()
                    .h_full()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(ink::line())
                    .bg(ink::card())
                    .shadow(segment_pill())
            },
        ))
        .child(
            view()
                .relative()
                .w(px(2.0))
                .h(px(15.0))
                .rounded(px(1.0))
                .bg(move || {
                    if store.settings_tab.get() == tab {
                        indicator_accent()
                    } else {
                        ink::clear()
                    }
                }),
        )
        .child(
            apply_font(text(label), chrome_font())
                .relative()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    if store.settings_tab.get() == tab {
                        ink::text()
                    } else {
                        ink::muted()
                    }
                }),
        )
}

/// Generous centered reading canvas directly over the warm archival paper.
pub(super) fn page_shell(content: View) -> View {
    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(
            scroll().flex_1().min_h(px(0.0)).child(
                view()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .px(px(36.0))
                    .py(px(30.0))
                    .child(content.w_full().max_w(px(740.0)).gap(px(24.0))),
            ),
        )
}

/// Open typographic header at the top of each Settings page.
pub(super) fn page_header(title: &'static str, subtitle: &'static str, right: View) -> View {
    column()
        .gap(px(12.0))
        .child(
            row()
                .items_end()
                .gap(px(12.0))
                .child(
                    column()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(3.0))
                        .child(
                            text(title)
                                .text_size(px(22.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .letter_spacing(px(-0.45))
                                .text_color(ink::text()),
                        )
                        .child(small(subtitle)),
                )
                .child(right),
        )
        .child(divider_h())
}

/// Editorial section heading with an optional right-aligned hint and engraved groove rule.
pub(super) fn section_head(title: &'static str, hint: Option<&'static str>) -> View {
    let mut top = row().child(section(title)).child(view().flex_1());
    if let Some(h) = hint {
        top = top.child(path(h));
    }
    column().gap(px(8.0)).child(top).child(divider_h())
}

/// Open two-column editorial preference row resting directly on the warm archival paper.
pub(super) fn setting_row(
    title: impl IntoReactive<SharedString>,
    subtitle: impl IntoReactive<SharedString>,
    control: View,
) -> View {
    row()
        .py(px(14.0))
        .gap(px(18.0))
        .child(
            column()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(body(title).font_weight(FontWeight::MEDIUM))
                .child(small(subtitle)),
        )
        .child(control)
}

/// Lightweight inline status tag (`default`, `configured`, `Ready`, etc.).
pub(super) fn pill_tag(label: impl IntoReactive<SharedString>, accent: bool) -> View {
    let (bg, fg, border) = if accent {
        (ink::klein_wash(), ink::klein(), ink::accent_border())
    } else {
        (ink::well(), ink::muted(), ink::line())
    };
    view()
        .px(px(7.0))
        .h(px(20.0))
        .flex()
        .flex_row()
        .items_center()
        .rounded(px(4.5))
        .border_1()
        .border_color(border)
        .bg(bg)
        .child(
            text(label)
                .font_family(MONO)
                .tabular_nums()
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg),
        )
}

/// Quiet positive/neutral status tag (`configured` / `unset` / `Ready`).
pub(super) fn status_pill(label: impl IntoReactive<SharedString>, ok: bool) -> View {
    let (bg, fg, border) = if ok {
        (ink::run_wash(), ink::run(), ink::run_border())
    } else {
        (ink::well(), ink::muted(), ink::line())
    };
    view()
        .px(px(7.0))
        .h(px(20.0))
        .flex()
        .flex_row()
        .items_center()
        .rounded(px(4.5))
        .border_1()
        .border_color(border)
        .bg(bg)
        .child(
            text(label)
                .font_family(MONO)
                .tabular_nums()
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg),
        )
}

/// Unified Quartermaster binding status pill + Enable/Disable/Uninstall controls.
pub(super) fn package_binding_controls(store: Store, pkg: &PackageEntry) -> View {
    let binding = pkg.binding_state();
    let mut r = row().gap(px(6.0));
    match binding {
        BindingState::Preinstalled => {
            return r.child(pill_tag("preinstalled", false));
        }
        BindingState::Active => {
            r = r.child(status_pill("active", true));
        }
        BindingState::SkillsOnly => {
            r = r.child(status_pill("skills only", true));
        }
        BindingState::Catalog => {
            r = r.child(status_pill("disabled", false));
        }
    }
    if binding == BindingState::Catalog
        || (binding == BindingState::SkillsOnly && pkg.export_kind != "skill")
    {
        let enable_id = pkg.id.clone();
        r = r.child(button_sized(
            "Enable",
            Tone::Plain,
            BtnSize::Xs,
            move || {
                store.toggle_package(&enable_id, true);
            },
        ));
    }
    if matches!(binding, BindingState::Active | BindingState::SkillsOnly) {
        let disable_id = pkg.id.clone();
        r = r.child(button_sized(
            "Disable",
            Tone::Plain,
            BtnSize::Xs,
            move || store.toggle_package(&disable_id, false),
        ));
    }
    let remove_id = pkg.id.clone();
    r.child(button_sized(
        "Uninstall",
        Tone::Danger,
        BtnSize::Xs,
        move || store.uninstall_package(&remove_id),
    ))
}
