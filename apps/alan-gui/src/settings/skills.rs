//! Installed Skills & Quartermaster Packages tab (`alan q list|enable|disable|uninstall`).

use nsh_core::prelude::*;

use crate::cli_bridge::PackageEntry;
use crate::components::{
    BtnSize, Tone, body, button_sized, card, column, divider_h, ink, path, row, section, small,
};
use crate::state::Store;

pub fn render(store: Store) -> View {
    let items = move || {
        store
            .packages
            .get()
            .into_iter()
            .filter(|p| p.export_kind != "mcp")
            .collect::<Vec<_>>()
    };

    let list_card = card()
        .p(px(14.0))
        .gap(px(8.0))
        .child(
            row()
                .child(section("Installed Skills & Packages"))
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
            move || items().is_empty(),
            || small("No skills or Quartermaster packages installed yet."),
        ))
        .child(each(
            items,
            |p: &PackageEntry| format!("{}:{}:{}", p.id, p.revision, p.root_binding),
            move |pkg, _| {
                let p = pkg.get();
                let active =
                    p.root_binding.starts_with("active") || p.root_binding == "preinstalled";
                let preinstalled = p.ownership == "preinstalled";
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
                                "{} · {} · root={} · {}",
                                p.export_kind, p.ownership, p.root_binding, p.summary
                            ))),
                    )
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
                    ))
            },
        ));

    let body_view = column().gap(px(14.0)).p(px(18.0)).child(list_card);

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(scroll().flex_1().min_h(px(0.0)).child(body_view))
}
