//! First-class `Memory` Desktop Tile (`Target::Memory`, Acme tag `/mnt/mem`).
//!
//! Pure `aP` projection of `/mnt/mem` with domain filtering, BM25/CJK recall search,
//! document inspection with `[[slug]]` wiki link traversal, and `alan.memory.*` Channel A controls.

pub(crate) mod ap_client;
mod brief;
mod store;
pub mod types;

#[cfg(test)]
mod tests;

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{ActionOutcome, AgentItem, ComponentDescriptor, OffPageDescriptor};
use nsh_ui_sdk::{
    AgentScope, DialogParts, DialogPartsConfig, InputParts, InputPartsConfig, SelectPartsConfig,
    register_control, use_dialog_parts, use_input_parts, use_part, use_revealed_scope_unit,
    use_select_parts, with_agent_scope,
};
use serde_json::json;

use crate::agent_bridge::{base_state, ids};
use crate::components::*;
use crate::state::Store;

pub(crate) use brief::morning_brief_card;
pub use types::{
    MEMORY_FALLBACK_MOUNT_PATH, MEMORY_MOUNT_PATH, MemoryDocument, MemoryEntry, MemoryIntent,
    MemoryOp, MemorySearchHit, MemoryState, MemoryUpdate,
};

/// Registers `alan.memory.*` semantic Channel A controls (`use_dialog_parts` + revealed scope).
pub(crate) fn register_controls(store: Store) {
    let default_domains = vec![
        AgentItem::new("all", "All Domains"),
        AgentItem::new("default", "default"),
        AgentItem::new("personal", "personal"),
        AgentItem::new("continuity", "continuity"),
    ];
    let off_page = vec![
        OffPageDescriptor::new("select")
            .id(ids::MEMORY_DOMAIN)
            .label("Memory Domain Filter")
            .closed(true)
            .items(default_domains.clone())
            .actions(["setValue"]),
        OffPageDescriptor::new("input")
            .id(ids::MEMORY_QUERY)
            .label("Memory Search Query")
            .actions(["setValue", "clear"]),
        OffPageDescriptor::new("button")
            .id(ids::MEMORY_SELECT)
            .label("Inspect Memory Document")
            .actions(["select"]),
    ];

    let _ = use_dialog_parts(
        DialogPartsConfig::new(ids::MEMORY_OPEN, "Memory", store.memory_open, move |open| {
            if open {
                store.open_memory();
            } else {
                store.close_memory();
            }
        })
        .close_on_backdrop(false)
        .section("Memory")
        .off_page(off_page),
    );

    use_revealed_scope_unit(
        move || store.memory_open.get(),
        move || {
            let _ = use_select_parts(
                SelectPartsConfig::new(
                    ids::MEMORY_DOMAIN,
                    "Memory Domain Filter",
                    default_domains.clone(),
                    move || {
                        Some(
                            untracked(|| store.memory.try_get())
                                .map(|m| m.domain)
                                .unwrap_or_else(|| "all".into()),
                        )
                    },
                    move |raw| {
                        let trimmed = raw.trim();
                        if trimmed.is_empty() {
                            return Err("domain cannot be empty".into());
                        }
                        store.set_memory_domain(trimmed.to_string());
                        Ok(())
                    },
                )
                .items_fn(move || {
                    let project_domain = untracked(|| {
                        store
                            .focused_project()
                            .map(|p| format!("project:{}", p.project_key))
                    });
                    untracked(|| store.memory.try_get())
                        .map(|m| {
                            m.domain_options(project_domain.as_deref())
                                .into_iter()
                                .map(|d| {
                                    let label = if d == "all" {
                                        "All Domains".to_string()
                                    } else {
                                        d.clone()
                                    };
                                    AgentItem::new(d, label)
                                })
                                .collect()
                        })
                        .unwrap_or_default()
                })
                .section("Memory")
                .reveal_by(ids::MEMORY_OPEN, true),
            );

            let _ = use_input_parts(
                InputPartsConfig::new(
                    ids::MEMORY_QUERY,
                    "Memory Search Query",
                    move || {
                        untracked(|| store.memory.try_get())
                            .map(|m| m.query)
                            .unwrap_or_default()
                    },
                    move |next| {
                        store.set_memory_query(next.to_string());
                        Ok(())
                    },
                )
                .on_clear(move || {
                    store.set_memory_query(String::new());
                    Ok(())
                })
                .section("Memory")
                .reveal_by(ids::MEMORY_OPEN, true),
            );

            with_agent_scope(
                AgentScope::section("Memory").reveal_by(ids::MEMORY_OPEN, true),
                || {
                    register_control(
                        ComponentDescriptor::new("button")
                            .id(ids::MEMORY_SELECT)
                            .label("Inspect Memory Document")
                            .state_fn(move || {
                                let mut map = base_state(ids::MEMORY_SELECT);
                                untracked(|| {
                                    if let Some(m) = store.memory.try_get() {
                                        map.insert("domain".into(), json!(m.domain));
                                        map.insert("entry_count".into(), json!(m.entries.len()));
                                        map.insert("hit_count".into(), json!(m.hits.len()));
                                        map.insert(
                                            "selected".into(),
                                            m.selected
                                                .as_ref()
                                                .map(|d| {
                                                    json!(format!(
                                                        "{}/{}",
                                                        d.domain, d.relative_path
                                                    ))
                                                })
                                                .unwrap_or(serde_json::Value::Null),
                                        );
                                    }
                                });
                                map
                            })
                            .action_with_context("select", move |_ctx, args| {
                                let Some(domain) = args
                                    .first()
                                    .and_then(|v| v.as_str())
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                else {
                                    return ActionOutcome::Error(
                                        "select requires [domain, relative_path]".to_string(),
                                    );
                                };
                                let Some(rel) = args
                                    .get(1)
                                    .and_then(|v| v.as_str())
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                else {
                                    return ActionOutcome::Error(
                                        "select requires [domain, relative_path]".to_string(),
                                    );
                                };
                                store.inspect_memory_ap(domain.to_string(), rel.to_string());
                                ActionOutcome::Ok
                            }),
                    );
                },
            );
        },
    );
}

/// Top-level `Memory` Desktop Tile (`/mnt/mem`).
pub fn render(store: Store) -> View {
    let content = with_agent_scope(AgentScope::section("Memory"), move || {
        column()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .gap(px(0.0))
            .bg(ink::window)
            .child(header(store))
            .child(divider_h())
            .child(
                row()
                    .items_stretch()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .gap(px(0.0))
                    .child(entries_pane(store))
                    .child(divider_v())
                    .child(document_pane(store)),
            )
    });

    if let Some(dialog) = use_part::<DialogParts>(ids::MEMORY_OPEN) {
        let (bound, _) = dialog.bind_content(content);
        bound
    } else {
        content
    }
}

fn header(store: Store) -> View {
    let domain_options = move || {
        let project_domain = store
            .memory
            .with(|m| m.bound_boot.clone())
            .and_then(|boot| store.matched_project_for_instance(&boot))
            .or_else(|| store.focused_project())
            .map(|p| format!("project:{}", p.project_key));
        store
            .memory
            .with(|m| m.domain_options(project_domain.as_deref()))
    };

    column()
        .gap(px(8.0))
        .px(px(16.0))
        .py(px(12.0))
        .bg(ink::sidebar)
        .child(
            row()
                .items_center()
                .gap(px(10.0))
                .child(symbol(
                    include_str!("../../assets/iconmcp/memory-drawers.path"),
                    ink::accent,
                ))
                .child(
                    column()
                        .gap(px(1.0))
                        .child(
                            row()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    body("Memory")
                                        .text_size(px(ts::TITLE))
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(mono_small(move || {
                                    store.memory.with(|m| m.mount_root.clone())
                                })),
                        )
                        .child(caption(
                            "Cross-session Memory Store projected over aP with BM25 and CJK recall.",
                        )),
                )
                .child(view().flex_1())
                .child(button_sized("Refresh", Tone::Plain, BtnSize::Xs, move || {
                    store.refresh_memory_preserving_live_bound()
                })),
        )
        .child(
            row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(each(
                    domain_options,
                    Clone::clone,
                    move |dom, _| {
                        let d_val = dom.get();
                        let d_sel = d_val.clone();
                        let d_click = d_val.clone();
                        let label = if d_val == "all" {
                            "All".to_string()
                        } else {
                            d_val
                        };
                        segment(
                            label,
                            move || store.memory.with(|m| m.domain == d_sel),
                            move || store.set_memory_domain(d_click.clone()),
                        )
                    },
                )),
        )
        .child({
            let search_field = input()
                .text_size(px(ts::BODY))
                .placeholder("Search memory (BM25 + CJK)…")
                .value(move || store.memory.with(|m| m.query.clone()))
                .on_submit(move |_: &str| store.refresh_bound_memory_ap());
            let bound = if let Some(parts) = use_part::<InputParts>(ids::MEMORY_QUERY) {
                parts.bind_input(search_field)
            } else {
                search_field.on_change(move |v: &str| store.set_memory_query(v.to_string()))
            };
            row()
                .items_center()
                .gap(px(8.0))
                .child(
                    view()
                        .flex_1()
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(R_MD))
                        .border_1()
                        .border_color(ink::line_strong)
                        .bg(ink::card)
                        .child(bound),
                )
                .child(when(
                    move || store.memory.with(|m| !m.query.is_empty()),
                    move || {
                        button_sized("Clear", Tone::Quiet, BtnSize::Xs, move || {
                            store.set_memory_query(String::new())
                        })
                    },
                ))
        })
}

fn entries_pane(store: Store) -> View {
    let has_query = move || store.memory.with(|m| !m.query.is_empty());
    let visible_entries = computed(move || store.memory.with(|m| m.visible_entries()));
    let visible_hits = computed(move || store.memory.with(|m| m.visible_hits()));

    column()
        .w(px(300.0))
        .min_w(px(240.0))
        .flex_shrink_0()
        .min_h(px(0.0))
        .gap(px(0.0))
        .bg(ink::sidebar)
        .child(
            row()
                .px(px(12.0))
                .py(px(8.0))
                .items_center()
                .gap(px(6.0))
                .child(section(move || {
                    if has_query() {
                        "Ranked Recall Hits"
                    } else {
                        "Memory Files"
                    }
                }))
                .child(view().flex_1())
                .child(caption(move || {
                    if has_query() {
                        format!("{} hits", visible_hits.with(Vec::len))
                    } else {
                        format!("{} files", visible_entries.with(Vec::len))
                    }
                })),
        )
        .child(divider_h())
        .child(
            scroll().flex_1().min_h(px(0.0)).child(
                column()
                    .p(px(8.0))
                    .gap(px(4.0))
                    .child(when(
                        move || store.memory.with(|m| m.error.is_some()),
                        move || {
                            card().p(px(10.0)).child(
                                small(move || {
                                    store.memory.with(|m| m.error.clone().unwrap_or_default())
                                })
                                .text_color(ink::danger),
                            )
                        },
                    ))
                    .child(when(
                        move || {
                            store
                                .memory
                                .with(|m| m.loading && m.entries.is_empty() && m.hits.is_empty())
                        },
                        || view().p(px(12.0)).child(small("Reading /mnt/mem over aP…")),
                    ))
                    .child(when(has_query, move || {
                        column()
                            .gap(px(4.0))
                            .child(when(
                                move || {
                                    !store.memory.with(|m| m.loading || m.error.is_some())
                                        && visible_hits.with(Vec::is_empty)
                                },
                                || view().p(px(12.0)).child(small("No matching memory hits.")),
                            ))
                            .child(each(
                                move || visible_hits.get(),
                                |h| (h.domain.clone(), h.relative_path.clone()),
                                move |item, _| {
                                    let hit = item.get();
                                    let d_sel = hit.domain.clone();
                                    let p_sel = hit.relative_path.clone();
                                    let d_click = hit.domain.clone();
                                    let p_click = hit.relative_path.clone();
                                    list_row(
                                        move || {
                                            store.memory.with(|m| {
                                                m.selected.as_ref().is_some_and(|s| {
                                                    s.domain == d_sel && s.relative_path == p_sel
                                                })
                                            })
                                        },
                                        move || {
                                            store
                                                .inspect_memory_ap(d_click.clone(), p_click.clone())
                                        },
                                    )
                                    .px(px(8.0))
                                    .py(px(6.0))
                                    .child(
                                        column()
                                            .gap(px(2.0))
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .child(
                                                row()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .child(
                                                        small(hit.relative_path)
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .truncate(),
                                                    )
                                                    .child(view().flex_1())
                                                    .child(caption(format!("{:.2}", hit.score))),
                                            )
                                            .child(caption(hit.domain))
                                            .child(when(
                                                {
                                                    let has_snip = !hit.snippet.is_empty();
                                                    move || has_snip
                                                },
                                                move || caption(hit.snippet.clone()).truncate(),
                                            )),
                                    )
                                },
                            ))
                    }))
                    .child(when(
                        move || !has_query(),
                        move || {
                            column()
                                .gap(px(4.0))
                                .child(when(
                                    move || {
                                        !store.memory.with(|m| m.loading)
                                            && visible_entries.with(Vec::is_empty)
                                    },
                                    || {
                                        view()
                                            .p(px(12.0))
                                            .child(small("No memory documents in this domain yet."))
                                    },
                                ))
                                .child(each(
                                    move || visible_entries.get(),
                                    |e| e.key(),
                                    move |item, _| {
                                        let entry = item.get();
                                        let d_sel = entry.domain.clone();
                                        let p_sel = entry.relative_path.clone();
                                        let d_click = entry.domain.clone();
                                        let p_click = entry.relative_path.clone();
                                        list_row(
                                            move || {
                                                store.memory.with(|m| {
                                                    m.selected.as_ref().is_some_and(|s| {
                                                        s.domain == d_sel
                                                            && s.relative_path == p_sel
                                                    })
                                                })
                                            },
                                            move || {
                                                store.inspect_memory_ap(
                                                    d_click.clone(),
                                                    p_click.clone(),
                                                )
                                            },
                                        )
                                        .px(px(8.0))
                                        .py(px(6.0))
                                        .child(
                                            column()
                                                .gap(px(2.0))
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .child(
                                                    row()
                                                        .items_center()
                                                        .gap(px(6.0))
                                                        .child(
                                                            small(entry.relative_path)
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .truncate(),
                                                        )
                                                        .child(view().flex_1())
                                                        .child(caption(format!(
                                                            "{}B",
                                                            entry.bytes
                                                        ))),
                                                )
                                                .child(caption(entry.domain)),
                                        )
                                    },
                                ))
                        },
                    )),
            ),
        )
}

fn document_pane(store: Store) -> View {
    column()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .gap(px(0.0))
        .child(
            scroll().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(
                column()
                    .p(px(16.0))
                    .gap(px(12.0))
                    .child(when(
                        move || store.memory.with(|m| m.doc_error.is_some()),
                        move || {
                            card().p(px(10.0)).child(
                                small(move || {
                                    store
                                        .memory
                                        .with(|m| m.doc_error.clone().unwrap_or_default())
                                })
                                .text_color(ink::danger),
                            )
                        },
                    ))
                    .child(when(
                        move || store.memory.with(|m| m.doc_loading),
                        || small("Loading document over aP…"),
                    ))
                    .child(when(
                        move || {
                            store
                                .memory
                                .with(|m| !m.doc_loading && m.selected.is_none())
                        },
                        || {
                            card().p(px(16.0)).gap(px(6.0)).child(body(
                                "Select a memory note on the left to inspect its contents.",
                            ))
                        },
                    ))
                    .child(dynamic(move || {
                        let Some(doc) = store.memory.with(|m| m.selected.clone()) else {
                            return view();
                        };
                        let domain_for_links = doc.domain.clone();
                        let revert_domain = doc.domain.clone();
                        let revert_path = doc.relative_path.clone();
                        let has_revisions = doc.revisions > 0;
                        let links = doc.wiki_links.clone();
                        card()
                            .p(px(14.0))
                            .gap(px(10.0))
                            .child(
                                row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        column()
                                            .gap(px(2.0))
                                            .child(
                                                body(format!(
                                                    "{}/{}",
                                                    doc.domain, doc.relative_path
                                                ))
                                                .font_weight(FontWeight::SEMIBOLD),
                                            )
                                            .child(mono_small(if doc.revisions > 0 {
                                                format!(
                                                    "{} · {} bytes · {} rev",
                                                    doc.ap_path, doc.bytes, doc.revisions
                                                )
                                            } else {
                                                format!("{} · {} bytes", doc.ap_path, doc.bytes)
                                            })),
                                    )
                                    .child(view().flex_1())
                                    .child(when(
                                        move || {
                                            has_revisions
                                                && store.memory_local_store_access()
                                                    == crate::quartermaster::store::LocalStoreAccess::CanonicalLocal
                                        },
                                        move || {
                                            let d = revert_domain.clone();
                                            let p = revert_path.clone();
                                            button_sized(
                                                "Revert",
                                                Tone::Plain,
                                                BtnSize::Xs,
                                                move || store.revert_memory(d.clone(), p.clone()),
                                            )
                                        },
                                    ))
                                    .child(when(
                                        move || {
                                            has_revisions
                                                && matches!(
                                                    store.memory_local_store_access(),
                                                    crate::quartermaster::store::LocalStoreAccess::RemoteProxy
                                                        | crate::quartermaster::store::LocalStoreAccess::IsolatedHost
                                                )
                                        },
                                        move || {
                                            caption(move || match store.memory_local_store_access() {
                                                crate::quartermaster::store::LocalStoreAccess::RemoteProxy => {
                                                    "Revert on remote Host"
                                                }
                                                crate::quartermaster::store::LocalStoreAccess::IsolatedHost => {
                                                    "Revert inside isolated/VM Host"
                                                }
                                                _ => "",
                                            })
                                        },
                                    ))
                                    .child(button_sized(
                                        "Close",
                                        Tone::Quiet,
                                        BtnSize::Xs,
                                        move || {
                                            store.close_memory_document();
                                        },
                                    )),
                            )
                            .child(when(
                                {
                                    let has_links = !links.is_empty();
                                    move || has_links
                                },
                                move || {
                                    let mut bar = row().flex_wrap().gap(px(6.0)).items_center();
                                    bar = bar.child(caption("Links:"));
                                    for slug in &links {
                                        let target_domain = domain_for_links.clone();
                                        let target_path = format!("wiki/{slug}.md");
                                        let label = format!("[[{slug}]]");
                                        bar = bar.child(button_sized(
                                            label,
                                            Tone::Quiet,
                                            BtnSize::Xs,
                                            move || {
                                                store.inspect_memory_ap(
                                                    target_domain.clone(),
                                                    target_path.clone(),
                                                );
                                            },
                                        ));
                                    }
                                    bar
                                },
                            ))
                            .child(divider_h())
                            .child(mono(doc.content))
                    })),
            ),
        )
}
