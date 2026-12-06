//! Memory Stores explorer & BM25/CJK search (`alan memory list|show --json`).

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_nsh::{InputParts, use_part};

use crate::agent_bridge::ids;
use crate::cli_bridge::MemorySearchHit;
use crate::components::{
    BtnSize, Tone, body, button_sized, caption, column, divider_h, hairline, ink, list_row, mono,
    path, row, segment, segmented_bar, small, sunken,
};
use crate::state::Store;

use super::{page_header, page_shell, section_head};

pub fn render(store: Store) -> View {
    let domain = store.memory_domain;
    let query = store.memory_query;
    let query_parts = use_part::<InputParts>(ids::SETTINGS_MEMORY_QUERY);

    let toolbar = row()
        .gap(px(10.0))
        .child(
            segmented_bar()
                .child(domain_segment(store, domain, query, "all"))
                .child(domain_segment(store, domain, query, "default"))
                .child(domain_segment(store, domain, query, "personal"))
                .child(domain_segment(store, domain, query, "continuity")),
        )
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
                .child({
                    let inp = input()
                        .placeholder("Search memory stores (BM25 + CJK)…")
                        .value(move || query.get())
                        .on_submit(move |v: &str| {
                            store.refresh_memory(domain.get_untracked(), v.to_string())
                        });
                    if let Some(p) = &query_parts {
                        p.bind_text_input(inp)
                    } else {
                        inp.on_change(move |v: &str| query.set(v.to_string()))
                    }
                }),
        )
        .child(button_sized(
            "Search",
            Tone::Primary,
            BtnSize::Sm,
            move || store.refresh_memory(domain.get_untracked(), query.get_untracked()),
        ));

    let results_group = column()
        .gap(px(0.0))
        .child(section_head(
            "Stored Entries & Matches",
            Some("alan memory list"),
        ))
        .child(when(
            move || {
                let rep = store.memory_list.get();
                rep.entries.is_empty() && rep.hits.is_empty()
            },
            || {
                view()
                    .py(px(16.0))
                    .child(small("No memory entries found in the selected domain."))
            },
        ))
        .child(each(
            move || store.memory_list.get().entries,
            Clone::clone,
            move |entry, idx| {
                let e = entry.get();
                let d = e.domain.clone();
                let p = e.relative_path.clone();
                let p_sel = e.relative_path.clone();
                column()
                    .gap(px(0.0))
                    .child(when(move || idx.get() > 0, hairline))
                    .child(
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
                        .py(px(10.0))
                        .child(body(e.relative_path))
                        .child(view().flex_1())
                        .child(caption(format!(
                            "{} · {}B · {} rev",
                            e.domain, e.bytes, e.revisions
                        ))),
                    )
            },
        ))
        .child(each(
            move || store.memory_list.get().hits,
            |h: &MemorySearchHit| {
                (
                    h.domain.clone(),
                    h.relative_path.clone(),
                    h.score.to_bits(),
                    h.snippet.clone(),
                )
            },
            move |hit, idx| {
                let h = hit.get();
                let d = h.domain.clone();
                let p = h.relative_path.clone();
                column()
                    .gap(px(0.0))
                    .child(when(move || idx.get() > 0, hairline))
                    .child(
                        list_row(|| false, move || store.inspect_memory(d.clone(), p.clone()))
                            .py(px(10.0))
                            .child(
                                row()
                                    .child(body(h.relative_path))
                                    .child(view().flex_1())
                                    .child(caption(format!("[{}] {:.2}", h.domain, h.score))),
                            )
                            .child(small(h.snippet)),
                    )
            },
        ));

    let preview = when(
        move || store.memory_show.get().is_some(),
        move || {
            column()
                .gap(px(10.0))
                .child(divider_h())
                .child(path(move || {
                    store
                        .memory_show
                        .get()
                        .map(|m| format!("[{}] {} ({} bytes)", m.domain, m.relative_path, m.bytes))
                        .unwrap_or_default()
                }))
                .child(
                    column()
                        .p(px(14.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(ink::line())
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

    page_shell(
        column()
            .child(page_header(
                "Memory Stores",
                "Inspect memfs markdown files and search across domains with BM25 + CJK matching.",
                view(),
            ))
            .child(toolbar)
            .child(results_group)
            .child(preview),
    )
}

fn domain_segment(
    store: Store,
    domain: Signal<String>,
    query: Signal<String>,
    target: &'static str,
) -> View {
    segment(
        target,
        move || domain.get() == target,
        move || {
            domain.set(target.to_string());
            store.refresh_memory(target.to_string(), query.get_untracked());
        },
    )
}
