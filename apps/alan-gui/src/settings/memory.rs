//! Memory Stores explorer & BM25/CJK search (`alan memory list|show --json`).

use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::cli_bridge::{MemoryListEntry, MemorySearchHit};
use crate::components::{
    Tone, body, button, caption, card, column, ink, list_row, mono, path, row, section, small,
    sunken,
};
use crate::state::Store;

pub fn render(store: Store) -> View {
    let domain = signal("all".to_string());
    let query = signal(String::new());

    let controls = card()
        .p(px(12.0))
        .gap(px(8.0))
        .child(
            row()
                .gap(px(6.0))
                .child(section("Memory Stores"))
                .child(view().flex_1())
                .child(domain_btn(store, domain, query, "all"))
                .child(domain_btn(store, domain, query, "default"))
                .child(domain_btn(store, domain, query, "personal"))
                .child(domain_btn(store, domain, query, "continuity")),
        )
        .child(
            row()
                .gap(px(8.0))
                .child(
                    view()
                        .flex_1()
                        .h(px(30.0))
                        .px(px(10.0))
                        .justify_center()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(ink::line_strong())
                        .bg(ink::well())
                        .shadow(sunken())
                        .child(
                            input()
                                .placeholder("Search memory stores (BM25 + CJK)…")
                                .value(move || query.get())
                                .on_change(move |v: &str| query.set(v.to_string()))
                                .on_submit(move |v: &str| {
                                    store.refresh_memory(domain.get_untracked(), v.to_string())
                                }),
                        ),
                )
                .child(button("Search", Tone::Primary, move || {
                    store.refresh_memory(domain.get_untracked(), query.get_untracked())
                })),
        );

    let files_card = card()
        .p(px(12.0))
        .gap(px(6.0))
        .child(when(
            move || {
                let rep = store.memory_list.get();
                rep.entries.is_empty() && rep.hits.is_empty()
            },
            || small("No memory entries found in the selected domain."),
        ))
        .child(each(
            move || store.memory_list.get().entries,
            |e: &MemoryListEntry| format!("{}:{}", e.domain, e.relative_path),
            move |entry, _| {
                let e = entry.get();
                let d = e.domain.clone();
                let p = e.relative_path.clone();
                let p_sel = e.relative_path.clone();
                list_row(
                    move || {
                        store
                            .memory_show
                            .get()
                            .is_some_and(|s| s.relative_path == p_sel)
                    },
                    move || store.inspect_memory(d.clone(), p.clone()),
                )
                .flex_row()
                .items_center()
                .child(body(e.relative_path))
                .child(view().flex_1())
                .child(caption(format!(
                    "{} · {}B · {} rev",
                    e.domain, e.bytes, e.revisions
                )))
            },
        ))
        .child(each(
            move || store.memory_list.get().hits,
            |h: &MemorySearchHit| format!("{}:{}", h.domain, h.relative_path),
            move |hit, _| {
                let h = hit.get();
                let d = h.domain.clone();
                let p = h.relative_path.clone();
                list_row(|| false, move || store.inspect_memory(d.clone(), p.clone()))
                    .child(
                        row()
                            .child(body(h.relative_path))
                            .child(view().flex_1())
                            .child(caption(format!("[{}] {:.2}", h.domain, h.score))),
                    )
                    .child(small(h.snippet))
            },
        ));

    let preview = when(
        move || store.memory_show.get().is_some(),
        move || {
            card()
                .p(px(12.0))
                .gap(px(6.0))
                .child(path(move || {
                    store
                        .memory_show
                        .get()
                        .map(|m| format!("[{}] {} ({} bytes)", m.domain, m.relative_path, m.bytes))
                        .unwrap_or_default()
                }))
                .child(
                    column()
                        .p(px(10.0))
                        .rounded(px(8.0))
                        .bg(ink::well())
                        .shadow(sunken())
                        .child(mono(move || {
                            store
                                .memory_show
                                .get()
                                .map(|m| m.content)
                                .unwrap_or_default()
                        })),
                )
        },
    );

    let body_view = column()
        .gap(px(12.0))
        .p(px(18.0))
        .child(controls)
        .child(files_card)
        .child(preview);

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(scroll().flex_1().min_h(px(0.0)).child(body_view))
}

fn domain_btn(
    store: Store,
    domain: Signal<String>,
    query: Signal<String>,
    target: &'static str,
) -> View {
    view()
        .rounded(px(8.0))
        .border_1()
        .border_color(move || {
            if domain.get() == target {
                ink::klein()
            } else {
                ink::clear()
            }
        })
        .child(button(target, Tone::Plain, move || {
            domain.set(target.to_string());
            store.refresh_memory(target.to_string(), query.get_untracked());
        }))
}
