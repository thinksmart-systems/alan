//! Quartermaster MCP Servers tab: installed MCP packages + Quick Add `mcp.json`.

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_nsh::{InputParts, SwitchParts, use_part};

use crate::agent_bridge::ids;
use crate::components::{
    BtnSize, Tone, body, button_sized, caption, column, hairline, ink, path, row, segment,
    segmented_bar, small, sunken,
};
use crate::state::Store;

use super::{package_binding_controls, page_header, page_shell, section_head};

pub fn render(store: Store) -> View {
    let mcp_json_parts = use_part::<InputParts>(ids::SETTINGS_MCP_JSON);
    let allow_net_parts = use_part::<SwitchParts>(ids::SETTINGS_MCP_ALLOW_NET);
    let mcp_json = store.mcp_json_draft;
    let allow_net = store.mcp_allow_net;
    let mcps = move || {
        store
            .packages
            .get()
            .into_iter()
            .filter(|p| p.export_kind == "mcp")
            .collect::<Vec<_>>()
    };

    let installed_group = column()
        .gap(px(0.0))
        .child(section_head("Installed MCP Servers", Some("alan q list")))
        .child(when(
            move || mcps().is_empty(),
            || {
                view()
                    .py(px(16.0))
                    .child(small("No MCP packages installed in Quartermaster yet. Paste an mcp.json below to install one."))
            },
        ))
        .child(each(
            mcps,
            Clone::clone,
            move |pkg, idx| {
                let p = pkg.get();
                column()
                    .gap(px(0.0))
                    .child(when(move || idx.get() > 0, hairline))
                    .child(
                        row()
                            .gap(px(10.0))
                            .py(px(12.0))
                            .child(
                                column()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .gap(px(2.0))
                                    .child(body(p.id.clone()).font_weight(FontWeight::MEDIUM))
                                    .child(path(format!(
                                        "{} · root={} · {}",
                                        p.revision, p.root_binding, p.summary
                                    ))),
                            )
                            .child(package_binding_controls(store, &p)),
                    )
            },
        ));

    let quick_add_group = column()
        .gap(px(12.0))
        .child(section_head(
            "Quick Add from mcp.json",
            Some("converts to alan-package.toml -> alan q install"),
        ))
        .child(
            view()
                .h(px(156.0))
                .p(px(12.0))
                .rounded(px(9.0))
                .border_1()
                .border_color(ink::line_strong())
                .bg(ink::well())
                .shadow(sunken())
                .child({
                    let inp = input()
                        .multiline(true)
                        .placeholder("{\"mcpServers\": {\"filesystem\": {\"command\": \"npx\", \"args\": [\"-y\", \"@modelcontextprotocol/server-filesystem\", \"/tmp\"]}}}")
                        .value(move || mcp_json.get());
                    if let Some(p) = &mcp_json_parts {
                        p.bind_text_input(inp)
                    } else {
                        inp.on_change(move |v: &str| mcp_json.set(v.to_string()))
                    }
                }),
        )
        .child(
            row()
                .gap(px(10.0))
                .items_center()
                .child(caption("Stdio network"))
                .child(
                    segmented_bar()
                        .child(segment("Confined", move || !allow_net.get(), {
                            let ap = allow_net_parts.clone();
                            move || {
                                if let Some(p) = &ap {
                                    let _ = p.set_checked(false);
                                } else {
                                    allow_net.set(false);
                                }
                            }
                        }))
                        .child(segment("Allow network", move || allow_net.get(), {
                            let ap = allow_net_parts.clone();
                            move || {
                                if let Some(p) = &ap {
                                    let _ = p.set_checked(true);
                                } else {
                                    allow_net.set(true);
                                }
                            }
                        })),
                )
                .child(caption("npx / uvx require Allow network"))
                .child(view().flex_1()),
        )
        .child(
            row()
                .gap(px(8.0))
                .child(button_sized(
                    "Insert sample",
                    Tone::Plain,
                    BtnSize::Sm,
                    move || {
                        mcp_json.set(
                            r#"{
  "mcpServers": {
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
    }
  }
}"#
                            .into(),
                        );
                    },
                ))
                .child(view().flex_1())
                .child(button_sized(
                    "Install & Enable",
                    Tone::Primary,
                    BtnSize::Md,
                    move || {
                        let raw = mcp_json.get_untracked();
                        if !raw.trim().is_empty() {
                            store.install_mcp_json(raw, allow_net.get_untracked());
                        }
                    },
                )),
        );

    page_shell(
        column()
            .child(page_header(
                "MCP Servers",
                "Manage Quartermaster MCP extensions or import any standard mcp.json snippet.",
                button_sized("Refresh", Tone::Plain, BtnSize::Xs, move || {
                    store.refresh_packages()
                }),
            ))
            .child(installed_group)
            .child(quick_add_group),
    )
}
