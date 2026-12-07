//! Dedicated full-page `Settings & Extensions` view (`⌘,`), keeping the
//! main workbench airy and unboxed with its own grouped sidebar and spacious
//! archival-paper pages.

mod general;
mod mcp;
mod memory;
mod routing;
mod skills;

use nsh_core::prelude::*;
use nsh_ui_agent::{ActionOutcome, AgentItem, ComponentDescriptor, OffPageDescriptor};
use nsh_ui_nsh::{
    AgentScope, DialogParts, DialogPartsConfig, InputPartsConfig, SelectPartsConfig,
    SwitchPartsConfig, TabsParts, TabsPartsConfig, register_control, use_dialog_parts,
    use_input_parts, use_part, use_revealed_scope_unit, use_select_parts, use_switch_parts,
    use_tabs_parts, with_agent_scope,
};
use serde_json::{Value, json};

use crate::agent_bridge::{base_state, ids, record_parts_handle};
use crate::cli_bridge::{BindingState, PackageEntry};
use crate::components::{
    BtnSize, MONO, Tone, apply_font, body, button_sized, caption, chrome_font, column, divider_h,
    divider_h_inset, indicator_accent, ink, kbd, list_row, list_row_view, path, row, section,
    segment_pill, small,
};
use crate::state::{SettingsTab, Store, ThemeMode};
use crate::tactile::{self, Click, play};

/// Registers Settings & Appearance semantic parts: always-live `SETTINGS_THEME` & `SETTINGS_STYLE`,
/// `SETTINGS_OPEN` (`use_dialog_parts` with `offPage` stubs), and `use_revealed_scope_unit`
/// children (`SETTINGS_TAB`, `SETTINGS_SOUND`, `SETTINGS_LAUNCH_MODE`, `SETTINGS_POSTURE`,
/// `SETTINGS_MCP_JSON`, `SETTINGS_MCP_ALLOW_NET`, `SETTINGS_MCP`, `SETTINGS_MEMORY_QUERY`).
pub(crate) fn register_settings_controls(store: Store) {
    let theme = use_switch_parts(
        SwitchPartsConfig::new(
            ids::SETTINGS_THEME,
            "Dark Theme",
            move || untracked(|| store.theme.try_get()).unwrap_or_default() == ThemeMode::Dark,
            move |dark| {
                store.theme.set(if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                });
                store.persist_prefs();
                Ok(())
            },
        )
        .section("Settings"),
    );
    record_parts_handle(theme.handle());

    let style = use_select_parts(
        SelectPartsConfig::from_choice(
            ids::SETTINGS_STYLE,
            "Style Edition",
            store.style,
            move |next| {
                store.style.set(next);
                store.persist_prefs();
                Ok(())
            },
        )
        .section("Settings"),
    );
    record_parts_handle(style.handle());

    let settings_open = use_dialog_parts(
        DialogPartsConfig::new(
            ids::SETTINGS_OPEN,
            "Settings & Extensions",
            store.settings_open,
            move |open| {
                if open {
                    store.open_settings();
                } else {
                    store.settings_open.set(false);
                }
            },
        )
        .close_on_backdrop(false)
        .section("Settings")
        .off_page(vec![
            OffPageDescriptor::new("tabs")
                .id(ids::SETTINGS_TAB)
                .label("Settings Tab")
                .section("Settings")
                .closed(true)
                .reveals(true)
                .items(vec![
                    AgentItem::new("mcp", "MCP Servers"),
                    AgentItem::new("routing", "Connections & Routing"),
                    AgentItem::new("skills", "Skills"),
                    AgentItem::new("memory", "Memory"),
                    AgentItem::new("general", "General"),
                ])
                .actions(["setValue"]),
            OffPageDescriptor::new("switch")
                .id(ids::SETTINGS_SOUND)
                .label("Click Sound")
                .section("Settings")
                .actions(["setChecked"]),
            OffPageDescriptor::new("select")
                .id(ids::SETTINGS_LAUNCH_MODE)
                .label("Default Launch Mode")
                .section("Settings")
                .closed(true)
                .items(vec![
                    AgentItem::new("fresh", "Standard"),
                    AgentItem::new("ephemeral", "Ephemeral"),
                ])
                .actions(["setValue"]),
            OffPageDescriptor::new("select")
                .id(ids::SETTINGS_POSTURE)
                .label("Default Trust Posture")
                .section("Settings")
                .closed(true)
                .confirm("Change default Alan host trust posture?")
                .items(vec![
                    AgentItem::new("governed", "Governed"),
                    AgentItem::new("smart", "Smart"),
                    AgentItem::new("trusted", "Trusted"),
                ])
                .actions(["setValue"]),
            OffPageDescriptor::new("input")
                .id(ids::SETTINGS_MCP_JSON)
                .label("Quick Add mcp.json")
                .secret(true)
                .section("Settings")
                .actions(["setValue", "clear"]),
            OffPageDescriptor::new("switch")
                .id(ids::SETTINGS_MCP_ALLOW_NET)
                .label("Allow Stdio Network")
                .section("Settings")
                .actions(["setChecked"]),
            OffPageDescriptor::new("button")
                .id(ids::SETTINGS_MCP)
                .label("Quartermaster MCP")
                .section("Settings")
                .confirm("Modify Quartermaster MCP package configuration?")
                .actions(["install", "enable", "disable", "uninstall"]),
            OffPageDescriptor::new("search-field")
                .id(ids::SETTINGS_MEMORY_QUERY)
                .label("Memory Search Query")
                .section("Settings")
                .actions(["setQuery", "setValue", "clear"]),
        ]),
    );
    record_parts_handle(settings_open.handle());

    use_revealed_scope_unit(
        move || store.settings_open.get(),
        move || {
            let tab = use_tabs_parts(
                TabsPartsConfig::from_choice(
                    ids::SETTINGS_TAB,
                    "Settings Tab",
                    store.settings_tab,
                    move |next| {
                        store.open_settings_tab(next);
                        Ok(())
                    },
                )
                .section("Settings")
                .reveal_by(ids::SETTINGS_OPEN, true),
            );
            record_parts_handle(tab.handle());

            let sound = use_switch_parts(
                SwitchPartsConfig::new(
                    ids::SETTINGS_SOUND,
                    "Click Sound",
                    move || untracked(|| store.sound_enabled.try_get()).unwrap_or(true),
                    move |enabled| {
                        store.sound_enabled.set(enabled);
                        tactile::set_enabled(enabled);
                        Ok(())
                    },
                )
                .section("Settings")
                .reveal_by(ids::SETTINGS_OPEN, true),
            );
            record_parts_handle(sound.handle());

            let launch_mode = use_select_parts(
                SelectPartsConfig::from_choice(
                    ids::SETTINGS_LAUNCH_MODE,
                    "Default Launch Mode",
                    store.default_mode,
                    move |next| {
                        store.default_mode.set(next);
                        Ok(())
                    },
                )
                .section("Settings")
                .reveal_by(ids::SETTINGS_OPEN, true),
            );
            record_parts_handle(launch_mode.handle());

            let posture = use_select_parts(
                SelectPartsConfig::from_choice(
                    ids::SETTINGS_POSTURE,
                    "Default Trust Posture",
                    store.default_posture,
                    move |next| {
                        store.default_posture.set(next);
                        store.persist_prefs();
                        Ok(())
                    },
                )
                .section("Settings")
                .reveal_by(ids::SETTINGS_OPEN, true)
                .confirm("Change default Alan host trust posture?"),
            );
            record_parts_handle(posture.handle());

            let mcp_json = use_input_parts(
                InputPartsConfig::new(
                    ids::SETTINGS_MCP_JSON,
                    "Quick Add mcp.json",
                    move || untracked(|| store.mcp_json_draft.try_get()).unwrap_or_default(),
                    move |next| {
                        store.mcp_json_draft.set(next.to_string());
                        Ok(())
                    },
                )
                .secret(true)
                .section("Settings")
                .reveal_by(ids::SETTINGS_OPEN, true)
                .on_clear(move || {
                    store.mcp_json_draft.set(String::new());
                    Ok(())
                }),
            );
            record_parts_handle(mcp_json.handle());

            let allow_net = use_switch_parts(
                SwitchPartsConfig::new(
                    ids::SETTINGS_MCP_ALLOW_NET,
                    "Allow Stdio Network",
                    move || untracked(|| store.mcp_allow_net.try_get()).unwrap_or(false),
                    move |allow| {
                        store.mcp_allow_net.set(allow);
                        Ok(())
                    },
                )
                .section("Settings")
                .reveal_by(ids::SETTINGS_OPEN, true),
            );
            record_parts_handle(allow_net.handle());

            let mcp_handle = with_agent_scope(
                AgentScope::section("Settings").reveal_by(ids::SETTINGS_OPEN, true),
                || {
                    register_control(
                        ComponentDescriptor::new("button")
                            .id(ids::SETTINGS_MCP)
                            .label("Quartermaster MCP")
                            .confirm("Modify Quartermaster MCP package configuration?")
                            .state_fn(move || {
                                let mut map = base_state(ids::SETTINGS_MCP);
                                map.insert(
                                    "package_count".into(),
                                    json!(untracked(|| store.packages.with(Vec::len))),
                                );
                                map
                            })
                            .action_with_context("install", move |ctx, args| {
                                let Some(raw) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected mcp.json string".into());
                                };
                                let allow_net =
                                    args.get(1).and_then(Value::as_bool).unwrap_or(false);
                                if let Err(err) =
                                    crate::cli_bridge::convert_mcp_json_packages(raw, allow_net)
                                {
                                    return ActionOutcome::Error(format!("{err:#}"));
                                }
                                store.install_mcp_json(raw.to_string(), allow_net);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("enable", move |ctx, args| {
                                let Some(pkg_id) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected package id".into());
                                };
                                store.toggle_package(pkg_id, true);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("disable", move |ctx, args| {
                                let Some(pkg_id) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected package id".into());
                                };
                                store.toggle_package(pkg_id, false);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("uninstall", move |ctx, args| {
                                let Some(pkg_id) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected package id".into());
                                };
                                store.uninstall_package(pkg_id);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            }),
                    )
                },
            );
            record_parts_handle(mcp_handle.as_ref());

            let memory_query = use_input_parts(
                InputPartsConfig::search(
                    ids::SETTINGS_MEMORY_QUERY,
                    "Memory Search Query",
                    move || untracked(|| store.memory_query.try_get()).unwrap_or_default(),
                    move |q| {
                        store.memory_query.set(q.to_string());
                        Ok(())
                    },
                )
                .section("Settings")
                .reveal_by(ids::SETTINGS_OPEN, true)
                .on_clear(move || {
                    store.memory_query.set(String::new());
                    Ok(())
                }),
            );
            record_parts_handle(memory_query.handle());
        },
    );
}

/// Left navigation rail shown when `settings_open` is active (matches the
/// workspace sidebar's exact `216px` width for a zero-jump transition).
pub fn render_rail(store: Store) -> View {
    let dialog = use_part::<DialogParts>(ids::SETTINGS_OPEN);
    let tab_parts = use_part::<TabsParts>(ids::SETTINGS_TAB);

    let back_row = if let Some(d) = &dialog {
        d.bind_close(list_row_view(|| false), "Back to workspace")
    } else {
        list_row(|| false, move || store.settings_open.set(false))
    }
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
    .child(kbd("Esc"));

    let mut nav_groups = column()
        .gap(px(12.0))
        .child(
            column()
                .gap(px(4.0))
                .child(view().px(px(6.0)).child(section("Extensions")))
                .child(nav_item(
                    store,
                    tab_parts.as_ref(),
                    "mcp",
                    "MCP Servers",
                    SettingsTab::Mcp,
                ))
                .child(nav_item(
                    store,
                    tab_parts.as_ref(),
                    "skills",
                    "Skills & Packages",
                    SettingsTab::Skills,
                )),
        )
        .child(
            column()
                .gap(px(4.0))
                .child(view().px(px(6.0)).child(section("Runtime & State")))
                .child(nav_item(
                    store,
                    tab_parts.as_ref(),
                    "routing",
                    "Connections & Routing",
                    SettingsTab::Routing,
                ))
                .child(nav_item(
                    store,
                    tab_parts.as_ref(),
                    "memory",
                    "Memory Stores",
                    SettingsTab::Memory,
                )),
        )
        .child(
            column()
                .gap(px(4.0))
                .child(view().px(px(6.0)).child(section("Preferences")))
                .child(nav_item(
                    store,
                    tab_parts.as_ref(),
                    "general",
                    "General & Sound",
                    SettingsTab::General,
                )),
        );
    if let Some(tabs) = &tab_parts {
        nav_groups = tabs.bind_list(nav_groups);
    }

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
        .child(back_row)
        .child(divider_h_inset())
        .child(nav_groups)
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
    let dialog = use_part::<DialogParts>(ids::SETTINGS_OPEN);
    let mut stage = view()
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
    if let Some(d) = &dialog {
        (stage, _) = d.bind_content(stage);
    }
    tactile::reveal(stage, 0.0, 6.0, None, tactile::CARD_MS, false)
}

fn nav_item(
    store: Store,
    tabs: Option<&TabsParts>,
    key: &'static str,
    label: &'static str,
    tab: SettingsTab,
) -> View {
    let item = view()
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
        );
    if let Some(t) = tabs {
        t.bind_trigger(item, key, label)
    } else {
        item.on_press(move || {
            play(Click::Toggle);
            store.open_settings_tab(tab);
        })
    }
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
