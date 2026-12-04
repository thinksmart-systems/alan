//! Installed Skills & Quartermaster Packages tab (`alan q list|enable|disable|uninstall`).

use nsh_core::prelude::*;

use crate::cli_bridge::PackageEntry;
use crate::components::{BtnSize, Tone, body, button_sized, column, hairline, path, row, small};
use crate::state::Store;

use super::{page_header, page_shell, pill_tag, section_head};

pub fn render(store: Store) -> View {
    let items = move || {
        store
            .packages
            .get()
            .into_iter()
            .filter(|p| p.export_kind != "mcp")
            .collect::<Vec<_>>()
    };

    let list_group = column()
        .gap(px(0.0))
        .child(section_head("Installed Packages", Some("alan q list")))
        .child(when(
            move || items().is_empty(),
            || {
                view()
                    .py(px(16.0))
                    .child(small("No skills or Quartermaster packages installed yet."))
            },
        ))
        .child(each(
            items,
            |p: &PackageEntry| format!("{}:{}:{}", p.id, p.revision, p.root_binding),
            move |pkg, idx| {
                let p = pkg.get();
                let active =
                    p.root_binding.starts_with("active") || p.root_binding == "preinstalled";
                let preinstalled = p.ownership == "preinstalled";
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
                                        "{} · {} · root={} · {}",
                                        p.export_kind, p.ownership, p.root_binding, p.summary
                                    ))),
                            )
                            .child(when(
                                move || preinstalled,
                                || pill_tag("preinstalled", false),
                            ))
                            .child(when(
                                move || !preinstalled,
                                move || {
                                    let tid = toggle_id.clone();
                                    let rid = remove_id.clone();
                                    row()
                                        .gap(px(6.0))
                                        .child(button_sized(
                                            if active { "Disable" } else { "Enable" },
                                            Tone::Plain,
                                            BtnSize::Xs,
                                            move || store.toggle_package(&tid, !active),
                                        ))
                                        .child(button_sized(
                                            "Uninstall",
                                            Tone::Danger,
                                            BtnSize::Xs,
                                            move || store.uninstall_package(&rid),
                                        ))
                                },
                            )),
                    )
            },
        ));

    page_shell(
        column()
            .child(page_header(
                "Skills & Packages",
                "Quartermaster packages and built-in Alan skills active across your sessions.",
                button_sized("Refresh", Tone::Plain, BtnSize::Xs, move || {
                    store.refresh_packages()
                }),
            ))
            .child(list_group),
    )
}
