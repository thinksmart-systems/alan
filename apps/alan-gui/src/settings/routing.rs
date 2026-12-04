//! Connections, Routing Accounts, Pools, and Runtime Role Bindings tab
//! backed read-only by `alan connection|account|pool|role list` (zero secrets shown).

use nsh_core::prelude::*;

use crate::components::{
    BtnSize, Tone, button_sized, caption, card, column, divider_h, ink, mono, path, row, section,
    small,
};
use crate::state::Store;

pub fn render(store: Store) -> View {
    let header = row()
        .child(section("Connections, Accounts & Model Routing"))
        .child(view().flex_1())
        .child(button_sized(
            "Refresh",
            Tone::Plain,
            BtnSize::Xs,
            move || store.refresh_routing(),
        ));

    let connections_card = list_section(
        "Connections",
        "alan connection list",
        "No connection profiles configured.",
        move || {
            store
                .routing
                .get()
                .map(|r| r.connections)
                .unwrap_or_default()
        },
    );
    let accounts_card = list_section(
        "Accounts & Quotas",
        "alan account list",
        "No routing accounts configured.",
        move || store.routing.get().map(|r| r.accounts).unwrap_or_default(),
    );
    let pools_card = list_section(
        "Routing Pools",
        "alan pool list",
        "No routing pools configured.",
        move || store.routing.get().map(|r| r.pools).unwrap_or_default(),
    );
    let roles_card = list_section(
        "Runtime Role Bindings",
        "alan role list",
        "No explicit role bindings.",
        move || store.routing.get().map(|r| r.roles).unwrap_or_default(),
    );

    let body_view = column()
        .gap(px(12.0))
        .p(px(18.0))
        .child(header)
        .child(path(
            "Secrets stay inside macOS Keychain / System Store and are never printed here.",
        ))
        .child(connections_card)
        .child(accounts_card)
        .child(pools_card)
        .child(roles_card);

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(scroll().flex_1().min_h(px(0.0)).child(body_view))
}

fn list_section(
    title: &'static str,
    cli_hint: &'static str,
    empty: &'static str,
    rows: impl Fn() -> Vec<String> + 'static,
) -> View {
    let rows_rc = std::rc::Rc::new(rows);
    let r_empty = rows_rc.clone();
    let r_each = rows_rc.clone();
    card()
        .p(px(12.0))
        .gap(px(8.0))
        .child(
            row()
                .child(small(title).font_weight(FontWeight::SEMIBOLD))
                .child(view().flex_1())
                .child(path(cli_hint)),
        )
        .child(divider_h())
        .child(when(move || r_empty().is_empty(), move || small(empty)))
        .child(each(
            move || r_each(),
            |line: &String| line.clone(),
            |line, _| structured_row(&line.get()),
        ))
}

fn structured_row(line: &str) -> View {
    let parts: Vec<&str> = line
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let box_view = view()
        .w_full()
        .overflow_hidden()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .p(px(8.0))
        .rounded(px(8.0))
        .bg(ink::well())
        .border_1()
        .border_color(ink::line());
    if parts.len() >= 2 {
        let primary = parts[0].to_string();
        let detail = parts[1..].join(" · ");
        box_view.child(
            column()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(mono(primary).font_weight(FontWeight::MEDIUM))
                .child(path(detail)),
        )
    } else if let Some((key, val)) = line.split_once(':') {
        box_view.child(
            column()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(caption(key.trim().to_string()))
                .child(mono(val.trim().to_string()).text_size(px(11.5))),
        )
    } else {
        box_view.child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .child(mono(line.to_string()).text_size(px(11.5))),
        )
    }
}
