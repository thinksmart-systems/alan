//! Quartermaster MCP Servers tab: installed MCP packages + Quick Add `mcp.json`.

use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::cli_bridge::PackageEntry;
use crate::components::{
    BtnSize, Tone, body, button_sized, column, hairline, ink, path, row, small, sunken,
};
use crate::state::Store;

use super::{page_header, page_shell, section_head, status_pill};

pub fn render(store: Store) -> View {
    let mcp_json = signal(String::new());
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
            |p: &PackageEntry| format!("{}:{}:{}", p.id, p.revision, p.root_binding),
            move |pkg, idx| {
                let p = pkg.get();
                let active = p.root_binding.starts_with("active");
                let toggle_id = p.id.clone();
                let remove_id = p.id.clone();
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
                            .child(status_pill(
                                if active { "enabled" } else { "disabled" },
                                active,
                            ))
                            .child(button_sized(
                                if active { "Disable" } else { "Enable" },
                                Tone::Plain,
                                BtnSize::Xs,
                                move || store.toggle_package(&toggle_id, !active),
                            ))
                            .child(button_sized(
                                "Uninstall",
                                Tone::Danger,
                                BtnSize::Xs,
                                move || store.uninstall_package(&remove_id),
                            )),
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
                .child(
                    input()
                        .multiline(true)
                        .placeholder("{\"mcpServers\": {\"filesystem\": {\"command\": \"npx\", \"args\": [\"-y\", \"@modelcontextprotocol/server-filesystem\", \"/tmp\"]}}}")
                        .value(move || mcp_json.get())
                        .on_change(move |v: &str| mcp_json.set(v.to_string())),
                ),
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
                            store.install_mcp_json(raw);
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
