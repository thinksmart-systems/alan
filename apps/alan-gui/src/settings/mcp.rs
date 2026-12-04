//! Quartermaster MCP Servers tab: installed MCP packages + Quick Add `mcp.json`.

use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::cli_bridge::PackageEntry;
use crate::components::{
    BtnSize, Tone, body, button_sized, caption, card, column, divider_h, ink, path, row, section,
    small, sunken,
};
use crate::state::Store;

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

    let installed_card = card()
        .p(px(14.0))
        .gap(px(8.0))
        .child(
            row()
                .child(section("Installed MCP Servers"))
                .child(view().flex_1())
                .child(button_sized(
                    "Refresh",
                    Tone::Plain,
                    BtnSize::Xs,
                    move || store.refresh_packages(),
                )),
        )
        .child(divider_h())
        .child(when(
            move || mcps().is_empty(),
            || small("No MCP packages installed in Quartermaster yet."),
        ))
        .child(each(
            mcps,
            |p: &PackageEntry| format!("{}:{}:{}", p.id, p.revision, p.root_binding),
            move |pkg, _| {
                let p = pkg.get();
                let active = p.root_binding.starts_with("active");
                let toggle_id = p.id.clone();
                let remove_id = p.id.clone();
                row()
                    .gap(px(8.0))
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .bg(ink::well())
                    .border_1()
                    .border_color(ink::line())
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
                    ))
            },
        ));

    let quick_add = card()
        .p(px(14.0))
        .gap(px(10.0))
        .child(
            row()
                .child(section("Quick Add from mcp.json"))
                .child(view().flex_1())
                .child(caption("converts to alan-package.toml -> alan q install")),
        )
        .child(divider_h())
        .child(
            view()
                .h(px(130.0))
                .p(px(10.0))
                .rounded(px(8.0))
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
                .child(button_sized("Insert sample", Tone::Quiet, BtnSize::Sm, move || {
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
                }))
                .child(view().flex_1())
                .child(button_sized("Install & Enable", Tone::Primary, BtnSize::Md, move || {
                    let raw = mcp_json.get_untracked();
                    if !raw.trim().is_empty() {
                        store.install_mcp_json(raw);
                    }
                })),
        );

    let body_view = column()
        .gap(px(14.0))
        .p(px(18.0))
        .child(installed_card)
        .child(quick_add);

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(scroll().flex_1().min_h(px(0.0)).child(body_view))
}
