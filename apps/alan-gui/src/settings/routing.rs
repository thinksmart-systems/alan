//! Connections, Routing Accounts, Pools, and Runtime Role Bindings tab
//! backed read-only by `alan connection|account|pool|role list` (zero secrets shown).

use nsh_core::prelude::*;

use crate::components::{Tone, button, card, column, mono, path, row, section, small};
use crate::state::Store;

pub fn render(store: Store) -> View {
    let header = row()
        .child(section("Connections, Accounts & Model Routing"))
        .child(view().flex_1())
        .child(button("Refresh", Tone::Plain, move || {
            store.refresh_routing()
        }));

    let connections_card = list_section(
        "Connections (`alan connection list`)",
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
        "Accounts & Quotas (`alan account list`)",
        "No routing accounts configured.",
        move || store.routing.get().map(|r| r.accounts).unwrap_or_default(),
    );
    let pools_card = list_section(
        "Routing Pools (`alan pool list`)",
        "No routing pools configured.",
        move || store.routing.get().map(|r| r.pools).unwrap_or_default(),
    );
    let roles_card = list_section(
        "Runtime Role Bindings (`alan role list`)",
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
    empty: &'static str,
    rows: impl Fn() -> Vec<String> + 'static,
) -> View {
    let rows_rc = std::rc::Rc::new(rows);
    let r_empty = rows_rc.clone();
    let r_each = rows_rc.clone();
    card()
        .p(px(12.0))
        .gap(px(6.0))
        .child(small(title))
        .child(when(move || r_empty().is_empty(), move || small(empty)))
        .child(each(
            move || r_each(),
            |line: &String| line.clone(),
            |line, _| mono(move || line.get()),
        ))
}
