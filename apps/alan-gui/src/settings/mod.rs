//! Full-page Settings (`⌘,`): General first (appearance, defaults for new
//! projects, command line), then connections and extensions.

pub(crate) mod companion;
mod custom_endpoint;
mod general;
mod integrations;
mod look;
mod mcp;
pub(crate) mod memory;
mod remote;
pub(crate) mod routing;
mod skills;
pub(crate) mod workstation;

use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{ActionOutcome, AgentItem, ComponentDescriptor, OffPageDescriptor};
use nsh_ui_sdk::{
    AgentChoice, AgentScope, DialogParts, DialogPartsConfig, InputPartsConfig, SelectPartsConfig,
    SwitchPartsConfig, TabsParts, TabsPartsConfig, register_control, use_dialog_parts,
    use_input_parts, use_part, use_revealed_scope_unit, use_select_parts, use_switch_parts,
    use_tabs_parts, with_agent_scope,
};
use serde_json::{Value, json};

use crate::agent_bridge::{base_state, ids};
use crate::cli_bridge::{BindingState, PackageEntry};
use crate::components::*;
use crate::state::{SettingsTab, Store};
use crate::tactile;

/// Registers Settings semantic parts: always-live `SETTINGS_THEME`, `SETTINGS_OPEN`
/// (`use_dialog_parts` with `offPage` stubs), and `use_revealed_scope_unit` children
/// (`SETTINGS_TAB`, `SETTINGS_LAUNCH_MODE`, `SETTINGS_POSTURE`,
/// `SETTINGS_MCP_JSON`, `SETTINGS_MCP_ALLOW_NET`, `SETTINGS_MCP`, `SETTINGS_MEMORY_QUERY`).
pub(crate) fn register_settings_controls(store: Store) {
    let _ = use_select_parts(
        SelectPartsConfig::from_choice(
            ids::SETTINGS_THEME,
            "Appearance",
            store.theme,
            move |next| {
                store.set_theme(next);
                Ok(())
            },
        )
        .section("Settings"),
    );

    let mut off_page = vec![
        OffPageDescriptor::new("tabs")
            .id(ids::SETTINGS_TAB)
            .label("Settings Tab")
            .closed(true)
            .reveals(true)
            .items(<SettingsTab as nsh_ui_sdk::AgentChoice>::agent_items())
            .actions(["setValue"]),
        OffPageDescriptor::new("select")
            .id(ids::SETTINGS_LAUNCH_MODE)
            .label("Default Launch Mode")
            .closed(true)
            .items(vec![
                AgentItem::new("fresh", "Standard"),
                AgentItem::new("ephemeral", "Ephemeral"),
            ])
            .actions(["setValue"]),
        OffPageDescriptor::new("select")
            .id(ids::SETTINGS_POSTURE)
            .label("Approvals for new chats")
            .closed(true)
            .confirm("Change approvals for new chats?")
            .items(crate::host_runner::Posture::agent_items())
            .actions(["setValue"]),
        OffPageDescriptor::new("input")
            .id(ids::SETTINGS_MCP_JSON)
            .label("Quick Add mcp.json")
            .secret(true)
            .actions(["setValue", "clear"]),
        OffPageDescriptor::new("switch")
            .id(ids::SETTINGS_MCP_ALLOW_NET)
            .label("Allow Stdio Network")
            .actions(["setChecked"]),
        OffPageDescriptor::new("button")
            .id(ids::SETTINGS_MCP)
            .label("Quartermaster MCP")
            .confirm("Modify Quartermaster MCP package configuration?")
            .actions(["install", "enable", "disable", "uninstall"]),
        OffPageDescriptor::new("search-field")
            .id(ids::SETTINGS_MEMORY_QUERY)
            .label("Memory Search Query")
            .actions(["setQuery", "setValue", "clear"]),
        OffPageDescriptor::new("switch")
            .id(ids::SETTINGS_REMOTE_REACHABILITY)
            .label("Remote Reachability")
            .confirm("Enable or disable Remote Reachability on this host?")
            .actions(["setChecked"]),
        OffPageDescriptor::new("input")
            .id(ids::SETTINGS_REMOTE_JOIN_TOKEN)
            .label("Remote Pairing Token Input")
            .secret(true)
            .actions(["setValue", "clear"]),
        OffPageDescriptor::new("button")
            .id(ids::SETTINGS_REMOTE_PAIR_TOKEN)
            .label("Generate Remote Pairing QR")
            .actions(["generate", "clear"]),
        OffPageDescriptor::new("button")
            .id(ids::SETTINGS_REMOTE_PEERS)
            .label("Paired Remote Peers")
            .confirm("Modify paired remote peer trust or attachment?")
            .actions(["refresh", "attach", "disconnect", "revoke"]),
    ];
    off_page.extend(companion::off_page_descriptors());
    off_page.extend(workstation::off_page_descriptors());

    let _ = use_dialog_parts(
        DialogPartsConfig::new(
            ids::SETTINGS_OPEN,
            "Settings",
            store.settings_open,
            move |open| {
                if open {
                    store.open_settings();
                } else {
                    store.close_settings();
                }
            },
        )
        .close_on_backdrop(false)
        .section("Settings")
        .off_page(off_page),
    );

    use_revealed_scope_unit(
        move || store.settings_open.get(),
        move || {
            let _ = use_tabs_parts(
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

            let _ = use_select_parts(
                SelectPartsConfig::from_choice(
                    ids::SETTINGS_LAUNCH_MODE,
                    "Default Launch Mode",
                    store.default_mode,
                    move |next| {
                        store.default_mode.set(next);
                        store.persist_prefs();
                        Ok(())
                    },
                )
                .section("Settings")
                .reveal_by(ids::SETTINGS_OPEN, true),
            );

            let _ = use_select_parts(
                SelectPartsConfig::from_choice(
                    ids::SETTINGS_POSTURE,
                    "Approvals for new chats",
                    store.default_posture,
                    move |next| {
                        store.default_posture.set(next);
                        store.persist_prefs();
                        Ok(())
                    },
                )
                .section("Settings")
                .reveal_by(ids::SETTINGS_OPEN, true)
                .confirm("Change approvals for new chats?"),
            );

            let _ = use_input_parts(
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

            let _ = use_switch_parts(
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

            let _ = with_agent_scope(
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

            let _ = use_input_parts(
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

            let _ = use_switch_parts(
                SwitchPartsConfig::new(
                    ids::SETTINGS_REMOTE_REACHABILITY,
                    "Remote Reachability",
                    move || {
                        untracked(|| store.remote.try_get())
                            .map(|r| r.status.enabled)
                            .unwrap_or(false)
                    },
                    move |enabled| {
                        store.toggle_remote_reachability(enabled);
                        Ok(())
                    },
                )
                .section("Settings")
                .reveal_by(ids::SETTINGS_OPEN, true)
                .confirm("Enable or disable Remote Reachability on this host?"),
            );

            let _ = use_input_parts(
                InputPartsConfig::new(
                    ids::SETTINGS_REMOTE_JOIN_TOKEN,
                    "Remote Pairing Token Input",
                    move || {
                        untracked(|| store.remote.try_get())
                            .map(|r| r.join_token_draft)
                            .unwrap_or_default()
                    },
                    move |next| {
                        store
                            .remote
                            .update(|r| r.join_token_draft = next.to_string());
                        Ok(())
                    },
                )
                .secret(true)
                .section("Settings")
                .reveal_by(ids::SETTINGS_OPEN, true)
                .on_clear(move || {
                    store.remote.update(|r| r.join_token_draft.clear());
                    Ok(())
                }),
            );

            let _ = with_agent_scope(
                AgentScope::section("Settings").reveal_by(ids::SETTINGS_OPEN, true),
                || {
                    register_control(
                        ComponentDescriptor::new("button")
                            .id(ids::SETTINGS_REMOTE_PAIR_TOKEN)
                            .label("Generate Remote Pairing QR")
                            .state_fn(move || {
                                let mut map = base_state(ids::SETTINGS_REMOTE_PAIR_TOKEN);
                                untracked(|| {
                                    store.remote.with(|r| {
                                        map.insert("has_token".into(), json!(r.pairing.is_some()));
                                        map.insert(
                                            "selected_role".into(),
                                            json!(r.pair_role.wire()),
                                        );
                                        map.insert(
                                            "token_role".into(),
                                            json!(
                                                r.pairing
                                                    .as_ref()
                                                    .map(|t| t.role.as_str())
                                                    .unwrap_or("")
                                            ),
                                        );
                                        map.insert(
                                            "qr_size".into(),
                                            json!(r.pairing.as_ref().map_or(0, |t| t.qr_size)),
                                        );
                                        map.insert(
                                            "ttl_secs".into(),
                                            json!(r.pairing.as_ref().map_or(0, |t| t.ttl_secs)),
                                        );
                                    });
                                });
                                map
                            })
                            .action_with_context("set_role", move |ctx, args| {
                                let raw = args.first().and_then(|v| {
                                    v.as_str()
                                        .or_else(|| v.get("role").and_then(Value::as_str))
                                });
                                let Some(raw) = raw else {
                                    return ActionOutcome::Error(
                                        "missing required `role` (standard | owner_mobile | owner_companion)"
                                            .into(),
                                    );
                                };
                                let Some(role) = crate::remote::PairingRole::parse_wire(raw) else {
                                    return ActionOutcome::Error(format!(
                                        "unsupported pairing role `{raw}`"
                                    ));
                                };
                                store.set_remote_pairing_role(role);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("generate", move |ctx, args| {
                                if !store.remote.with_untracked(|r| r.status.enabled) {
                                    return ActionOutcome::Error(
                                        "Enable Remote Reachability first".into(),
                                    );
                                }
                                let role = match args.first() {
                                    Some(arg) => {
                                        let Some(raw) = arg
                                            .as_str()
                                            .or_else(|| arg.get("role").and_then(Value::as_str))
                                        else {
                                            return ActionOutcome::Error(
                                                "invalid pairing `role` argument".into(),
                                            );
                                        };
                                        match crate::remote::PairingRole::parse_wire(raw) {
                                            Some(role) => role,
                                            None => {
                                                return ActionOutcome::Error(format!(
                                                    "unsupported pairing role `{raw}`"
                                                ));
                                            }
                                        }
                                    }
                                    None => store.remote.with_untracked(|r| r.pair_role),
                                };
                                store.generate_remote_pairing_token_for_role(role);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("clear", move |ctx, _| {
                                store.clear_remote_pairing_token();
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            }),
                    );
                    register_control(
                        ComponentDescriptor::new("button")
                            .id(ids::SETTINGS_REMOTE_PEERS)
                            .label("Paired Remote Peers")
                            .confirm("Modify paired remote peer trust or attachment?")
                            .state_fn(move || {
                                let mut map = base_state(ids::SETTINGS_REMOTE_PEERS);
                                untracked(|| {
                                    store.remote.with(|r| {
                                        map.insert(
                                            "reachability_enabled".into(),
                                            json!(r.status.enabled),
                                        );
                                        map.insert(
                                            "host_running".into(),
                                            json!(r.status.host_running),
                                        );
                                        map.insert(
                                            "sleep_assertion".into(),
                                            json!(r.status.sleep_assertion.wire()),
                                        );
                                        map.insert(
                                            "paired_peer_count".into(),
                                            json!(r.paired_peer_count()),
                                        );
                                        map.insert(
                                            "attachments".into(),
                                            json!(
                                                r.attachments
                                                    .iter()
                                                    .map(|a| json!({
                                                        "peer_id": a.peer_id,
                                                        "device_label": a.device_label,
                                                        "status": a.status_label(),
                                                        "boot_id": a.boot_id(),
                                                        "lease_id": a.lease_id(),
                                                    }))
                                                    .collect::<Vec<_>>()
                                            ),
                                        );
                                    });
                                });
                                map
                            })
                            .action_with_context("refresh", move |ctx, _| {
                                store.refresh_remote();
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("attach", move |ctx, args| {
                                let Some(peer_id) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected peer id".into());
                                };
                                let label = store.remote.with_untracked(|r| {
                                    r.peers
                                        .iter()
                                        .find(|p| p.peer_id == peer_id)
                                        .map(|p| p.device_label.clone())
                                        .unwrap_or_else(|| peer_id.to_string())
                                });
                                let lease = args.get(1).and_then(Value::as_str).map(String::from);
                                store.attach_remote_peer(peer_id.to_string(), label, lease);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("disconnect", move |ctx, args| {
                                let Some(peer_id) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected peer id".into());
                                };
                                store.disconnect_remote_peer(peer_id);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            })
                            .action_with_context("revoke", move |ctx, args| {
                                let Some(peer_id) = args.first().and_then(Value::as_str) else {
                                    return ActionOutcome::Error("expected peer id".into());
                                };
                                let label = store.remote.with_untracked(|r| {
                                    r.peers
                                        .iter()
                                        .find(|p| p.peer_id == peer_id)
                                        .map(|p| p.device_label.clone())
                                        .unwrap_or_else(|| peer_id.to_string())
                                });
                                store.revoke_remote_peer(peer_id.to_string(), label);
                                ctx.emit_commit();
                                ActionOutcome::Ok
                            }),
                    )
                },
            );
            companion::register_controls(store);
            workstation::register_controls(store);
        },
    );
}

/// Settings navigation, separate from desktop navigation.
pub fn render_rail(store: Store) -> View {
    let tab_parts = use_part::<TabsParts>(ids::SETTINGS_TAB);

    let group = |label: &'static str, first: bool| {
        view()
            .px(px(8.0))
            .pt(px(if first { 4.0 } else { 12.0 }))
            .pb(px(4.0))
            .child(group_label(label))
    };
    let mut nav_groups = column()
        .gap(px(1.0))
        .child(group("Preferences", true))
        .child(nav_item(
            store,
            tab_parts.as_ref(),
            "general",
            "General",
            SettingsTab::General,
        ))
        .child(nav_item(
            store,
            tab_parts.as_ref(),
            "workstation",
            "Workstation",
            SettingsTab::Workstation,
        ))
        .child(nav_item(
            store,
            tab_parts.as_ref(),
            "remote",
            "Remote",
            SettingsTab::Remote,
        ))
        .child(nav_item(
            store,
            tab_parts.as_ref(),
            "companion",
            "Companion",
            SettingsTab::Companion,
        ))
        .child(group("Intelligence", false))
        .child(nav_item(
            store,
            tab_parts.as_ref(),
            "routing",
            "Models",
            SettingsTab::Routing,
        ))
        .child(nav_item(
            store,
            tab_parts.as_ref(),
            "accounts",
            "Accounts",
            SettingsTab::Accounts,
        ))
        .child(nav_item(
            store,
            tab_parts.as_ref(),
            "pools",
            "Pools",
            SettingsTab::Pools,
        ))
        .child(group("Extensions", false))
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
        ))
        .child(nav_item(
            store,
            tab_parts.as_ref(),
            "memory",
            "Memory",
            SettingsTab::Memory,
        ))
        .child(nav_item(
            store,
            tab_parts.as_ref(),
            "integrations",
            "Integrations",
            SettingsTab::Integrations,
        ));
    if let Some(tabs) = &tab_parts {
        nav_groups = tabs.bind_list_with_presence(nav_groups);
    }

    column()
        .w(move || {
            px(if store.desktop.settings_width() < 500. {
                140.
            } else if store.desktop.settings_width() < 700. {
                150.
            } else {
                172.
            })
        })
        .h_full()
        .flex_shrink_0()
        .gap(px(0.0))
        .p(px(8.0))
        .bg(ink::sidebar)
        .child(nav_groups)
        .child(view().flex_1())
        .child(when(
            move || store.cli_busy.get(),
            || view().px(px(8.0)).child(caption("Syncing…")),
        ))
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
            move || {
                matches!(
                    store.settings_tab.get(),
                    SettingsTab::Routing | SettingsTab::Accounts | SettingsTab::Pools
                )
            },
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
            move || store.settings_tab.get() == SettingsTab::Integrations,
            move || integrations::render(store),
        ))
        .child(when(
            move || store.settings_tab.get() == SettingsTab::General,
            move || general::render(store),
        ))
        .child(when(
            move || store.settings_tab.get() == SettingsTab::Remote,
            move || remote::render(store),
        ))
        .child(when(
            move || store.settings_tab.get() == SettingsTab::Companion,
            move || companion::render(store),
        ))
        .child(when(
            move || store.settings_tab.get() == SettingsTab::Workstation,
            move || workstation::render(store),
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
    let icon_path = match tab {
        SettingsTab::General => include_str!("../../assets/iconmcp/sliders.path"),
        SettingsTab::Workstation => include_str!("../../assets/iconmcp/terminal.path"),
        SettingsTab::Remote => include_str!("../../assets/iconmcp/globe.path"),
        SettingsTab::Companion => include_str!("../../assets/iconmcp/monitor.path"),
        SettingsTab::Routing => include_str!("../../assets/iconmcp/model-cube.path"),
        SettingsTab::Accounts => include_str!("../../assets/iconmcp/user.path"),
        SettingsTab::Pools => include_str!("../../assets/iconmcp/layers.path"),
        SettingsTab::Mcp => include_str!("../../assets/iconmcp/mcp-server.path"),
        SettingsTab::Skills => include_str!("../../assets/iconmcp/box.path"),
        SettingsTab::Memory => include_str!("../../assets/iconmcp/memory-drawers.path"),
        SettingsTab::Integrations => include_str!("../../assets/iconmcp/app-integration.path"),
    };
    let item = row()
        .h(px(30.0))
        .px(px(8.0))
        .gap(px(8.0))
        .rounded(px(R_SM))
        .cursor_pointer()
        .bg(move || {
            if store.settings_tab.get() == tab {
                ink::accent_wash()
            } else {
                ink::clear()
            }
        })
        .hover(|s| s.bg(ink::hover()))
        .child(symbol(icon_path, move || {
            if store.settings_tab.get() == tab {
                ink::accent()
            } else {
                ink::muted()
            }
        }))
        .child(body(label).text_color(move || {
            if store.settings_tab.get() == tab {
                ink::accent()
            } else {
                ink::text()
            }
        }));
    if let Some(t) = tabs {
        t.bind_trigger(item, key, label)
    } else {
        item.on_press(move || {
            store.open_settings_tab(tab);
        })
    }
}

/// Centered settings page column.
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
                    .px(px(20.0))
                    .py(px(20.0))
                    .child(content.w_full().max_w(px(660.0)).gap(px(16.0))),
            ),
        )
}

/// Page title and one-line description.
pub(super) fn page_header(title: &'static str, subtitle: &'static str, right: View) -> View {
    column().gap(px(12.0)).child(
        row()
            .items_end()
            .gap(px(12.0))
            .child(
                column()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(px(4.0))
                    .child(display(title))
                    .child(small(subtitle)),
            )
            .child(right),
    )
}

/// Section heading with an optional right-aligned hint.
pub(super) fn section_head(title: &'static str, hint: Option<&'static str>) -> View {
    let mut top = row().child(section(title)).child(view().flex_1());
    if let Some(h) = hint {
        top = top.child(path(h));
    }
    column()
        .gap(px(8.0))
        .pt(px(8.0))
        .child(top)
        .child(divider_h())
}

/// Two-column preference row: label and explanation on the left, control on the right.
pub(super) fn setting_row(
    title: impl IntoReactive<SharedString>,
    subtitle: impl IntoReactive<SharedString>,
    control: View,
) -> View {
    setting_line(
        body(title).font_weight(FontWeight::MEDIUM),
        subtitle,
        control,
    )
}

fn setting_line(
    label: impl IntoElement,
    subtitle: impl IntoReactive<SharedString>,
    control: View,
) -> View {
    row()
        .flex_wrap()
        .py(px(10.0))
        .gap(px(12.0))
        .child(
            column()
                .flex_1()
                .min_w(px(140.0))
                .gap(px(2.0))
                .child(label)
                .child(small(subtitle)),
        )
        .child(control)
}

/// Neutral or accent tag (`default`, `configured`, …).
pub(super) fn pill_tag(label: impl IntoReactive<SharedString>, accent: bool) -> View {
    if accent {
        tag_toned(label, ink::accent, ink::accent_wash)
    } else {
        tag_toned(label, ink::muted, ink::select)
    }
}

/// Positive or neutral status tag (`active`, `unset`, `Ready`).
pub(super) fn status_pill(label: impl IntoReactive<SharedString>, ok: bool) -> View {
    if ok {
        tag_toned(label, ink::run, ink::run_wash)
    } else {
        tag_toned(label, ink::muted, ink::select)
    }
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
    let remove_name = pkg.id.clone();
    let uninstall_btn = button_sized_view(
        move || {
            if store.cli_busy.get() {
                "Uninstall…"
            } else {
                "Uninstall"
            }
        },
        Tone::Danger,
        BtnSize::Sm,
    )
    .opacity(move || {
        if store.cli_busy.get() {
            0.7_f32
        } else if store.quitting.get() {
            0.45_f32
        } else {
            1.0_f32
        }
    })
    .on_press(move || {
        if store.quitting.get_untracked() || store.cli_busy.get_untracked() {
            return;
        }
        let id_confirm = remove_id.clone();
        store.request_confirm(
            format!("Uninstall {remove_name}?"),
            format!("This removes `{remove_name}` from Quartermaster and unbinds it from Alan."),
            "Uninstall",
            move || store.uninstall_package(&id_confirm),
        );
    });
    r.child(view().pl(px(12.0)).child(uninstall_btn))
}
