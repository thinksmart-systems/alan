//! Memory Stores explorer & BM25/CJK search (`alan memory list|show --json`).

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::{InputParts, use_part};

use crate::agent_bridge::ids;
use crate::cli_bridge::MemorySearchHit;
use crate::components::*;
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
                .rounded(px(crate::components::R_MD))
                .border_1()
                .border_color(ink::line_strong)
                .bg(ink::well)
                .child({
                    let inp = input()
                        .placeholder("Search memory…")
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
            let links = computed(move || {
                store
                    .memory_show
                    .get()
                    .map(|m| extract_wiki_slugs(&m.content))
                    .unwrap_or_default()
            });
            let can_revert = move || store.memory_show_revisions.get() > 0;
            column()
                .gap(px(10.0))
                .child(divider_h())
                .child(
                    row()
                        .items_center()
                        .gap(px(8.0))
                        .child(path(move || {
                            store
                                .memory_show
                                .get()
                                .map(|m| {
                                    format!("[{}] {} ({} bytes)", m.domain, m.relative_path, m.bytes)
                                })
                                .unwrap_or_default()
                        }))
                        .child(view().flex_1())
                        .child(when(can_revert, move || {
                            button_sized("Revert", Tone::Quiet, BtnSize::Xs, move || {
                                if let Some(shown) = store.memory_show.get_untracked() {
                                    let d = shown.domain;
                                    let p = shown.relative_path;
                                    store.request_confirm(
                                        "Revert memory file?",
                                        format!(
                                            "Restore the previous revision of {} in [{}] from .revisions/?",
                                            p, d
                                        ),
                                        "Revert",
                                        move || store.revert_memory(d.clone(), p.clone()),
                                    );
                                }
                            })
                        })),
                )
                .child(when(
                    move || !links.with(Vec::is_empty),
                    move || {
                        row()
                            .gap(px(6.0))
                            .items_center()
                            .child(caption("Linked topics:"))
                            .child(each(
                                move || links.get(),
                                Clone::clone,
                                move |slug, _| {
                                    let s = slug.get();
                                    let label = format!("[[{s}]]");
                                    let target = format!("topics/{s}.md");
                                    button_sized(label, Tone::Quiet, BtnSize::Xs, move || {
                                        if let Some(shown) = store.memory_show.get_untracked() {
                                            store.inspect_memory(shown.domain, target.clone());
                                        }
                                    })
                                },
                            ))
                    },
                ))
                .child(
                    column()
                        .p(px(14.0))
                        .rounded(px(crate::components::R_MD))
                        .border_1()
                        .border_color(ink::line)
                        .bg(ink::well)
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
                "Inspect memory notes and search across domains.",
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

/// Non-blocking once-per-local-day Morning Brief card rendered above the Composer
/// on both the blank landing stage and active conversation stage.
pub(crate) fn morning_brief_card<F>(store: Store, domain: F) -> View
where
    F: Fn() -> String + Copy + 'static,
{
    effect(move || {
        store.refresh_memory_brief(domain());
    });
    view().child(when(
        move || store.due_memory_brief(&domain()).is_some(),
        move || {
            store.mark_memory_brief_presented(domain());
            let report = computed(move || store.due_memory_brief(&domain()));
            let highlights = computed(move || {
                report
                    .get()
                    .and_then(|r| r.brief)
                    .map(|b| b.highlights.into_iter().take(5).collect::<Vec<_>>())
                    .unwrap_or_default()
            });
            let conflicts = computed(move || {
                report
                    .get()
                    .and_then(|r| r.brief)
                    .map(|b| b.conflicts)
                    .unwrap_or_default()
            });
            let reflections = computed(move || {
                report
                    .get()
                    .and_then(|r| r.brief)
                    .map(|b| b.reflections)
                    .unwrap_or_default()
            });
            let expanded_diff_id: Signal<Option<String>> = signal(None);
            card()
                .p(px(14.0))
                .mb(px(8.0))
                .gap(px(8.0))
                .child(
                    row()
                        .items_center()
                        .gap(px(8.0))
                        .child(body("Morning Brief").font_weight(FontWeight::SEMIBOLD))
                        .child(caption(move || {
                            report
                                .get()
                                .and_then(|r| r.brief)
                                .map(|b| {
                                    format!(
                                        "Updated from {} recent session{}",
                                        b.rollouts_consolidated,
                                        if b.rollouts_consolidated == 1 {
                                            ""
                                        } else {
                                            "s"
                                        }
                                    )
                                })
                                .unwrap_or_default()
                        }))
                        .child(view().flex_1())
                        .child(button_sized(
                            "Dismiss",
                            Tone::Quiet,
                            BtnSize::Xs,
                            move || store.dismiss_memory_brief(domain()),
                        )),
                )
                .child(each(
                    move || highlights.get(),
                    Clone::clone,
                    |item, _| small(format!("• {}", item.get())),
                ))
                .child(when(
                    move || !conflicts.with(Vec::is_empty),
                    move || {
                        column()
                            .gap(px(4.0))
                            .pt(px(2.0))
                            .child(caption("Needs a quick check").text_color(ink::wait))
                            .child(each(
                                move || conflicts.get(),
                                |c| (c.target_path.clone(), c.summary.clone()),
                                |c, _| {
                                    let conflict = c.get();
                                    row()
                                        .gap(px(6.0))
                                        .items_center()
                                        .child(
                                            small(format!("! {}", conflict.summary))
                                                .text_color(ink::wait),
                                        )
                                        .child(mono(conflict.target_path))
                                },
                            ))
                    },
                ))
                .child(when(
                    move || !reflections.with(Vec::is_empty),
                    move || {
                        column()
                            .gap(px(6.0))
                            .pt(px(4.0))
                            .child(caption("Suggested improvements"))
                            .child(each(
                                move || reflections.get(),
                                |r| r.id.clone(),
                                move |r, _| {
                                    let item = r.get();
                                    let diff_id = item.id.clone();
                                    let diff_id_label = item.id.clone();
                                    let diff_id_show = item.id.clone();
                                    let apply_id = item.id.clone();
                                    let apply_kind = item.target_kind.clone();
                                    let dismiss_id = item.id.clone();
                                    let can_apply = item.target_kind != "system_diagnostic";
                                    let diff_text = item.unified_diff.clone();
                                    let eval_delta = item.eval_delta_summary.clone();
                                    column()
                                        .gap(px(4.0))
                                        .child(
                                            row()
                                                .gap(px(6.0))
                                                .items_center()
                                                .child(small(format!("• {}", item.summary)))
                                                .child(mono(item.target_path.clone())),
                                        )
                                        .child(when(
                                            move || eval_delta.is_some(),
                                            move || {
                                                caption(
                                                    item.eval_delta_summary
                                                        .clone()
                                                        .unwrap_or_default(),
                                                )
                                            },
                                        ))
                                        .child(
                                            row()
                                                .gap(px(6.0))
                                                .items_center()
                                                .child(when(
                                                    {
                                                        let has_diff = diff_text.is_some();
                                                        move || has_diff
                                                    },
                                                    move || {
                                                        let toggle_id = diff_id.clone();
                                                        let label_id = diff_id_label.clone();
                                                        button_sized(
                                                            move || {
                                                                if expanded_diff_id.get().as_deref()
                                                                    == Some(label_id.as_str())
                                                                {
                                                                    "Hide diff"
                                                                } else {
                                                                    "View diff"
                                                                }
                                                            },
                                                            Tone::Quiet,
                                                            BtnSize::Xs,
                                                            move || {
                                                                expanded_diff_id.update(|cur| {
                                                                    if cur.as_deref()
                                                                        == Some(toggle_id.as_str())
                                                                    {
                                                                        *cur = None;
                                                                    } else {
                                                                        *cur =
                                                                            Some(toggle_id.clone());
                                                                    }
                                                                });
                                                            },
                                                        )
                                                    },
                                                ))
                                                .child(when(
                                                    move || can_apply,
                                                    move || {
                                                        let aid = apply_id.clone();
                                                        let akind = apply_kind.clone();
                                                        button_sized(
                                                            "Apply",
                                                            Tone::Quiet,
                                                            BtnSize::Xs,
                                                            move || {
                                                                store.apply_reflection(
                                                                    domain(),
                                                                    aid.clone(),
                                                                    akind.clone(),
                                                                );
                                                            },
                                                        )
                                                    },
                                                ))
                                                .child(button_sized(
                                                    "Dismiss",
                                                    Tone::Quiet,
                                                    BtnSize::Xs,
                                                    move || {
                                                        store.dismiss_reflection(
                                                            domain(),
                                                            dismiss_id.clone(),
                                                        );
                                                    },
                                                )),
                                        )
                                        .child(when(
                                            move || {
                                                diff_text.is_some()
                                                    && expanded_diff_id.get().as_deref()
                                                        == Some(diff_id_show.as_str())
                                            },
                                            move || {
                                                card().p(px(8.0)).child(mono(
                                                    item.unified_diff.clone().unwrap_or_default(),
                                                ))
                                            },
                                        ))
                                },
                            ))
                    },
                ))
                .child(
                    row()
                        .items_center()
                        .gap(px(8.0))
                        .pt(px(2.0))
                        .child(caption("Reply below to adjust anything"))
                        .child(view().flex_1())
                        .child(button_sized(
                            "Inspect in Memory ↗",
                            Tone::Quiet,
                            BtnSize::Xs,
                            move || store.open_memory_settings_for(domain()),
                        )),
                )
        },
    ))
}

/// Extract unique valid `[[slug]]` wiki cross-links from a memory markdown body.
pub(crate) fn extract_wiki_slugs(content: &str) -> Vec<String> {
    let mut slugs = Vec::new();
    let mut rest = content;
    while let Some(start) = rest.find("[[") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("]]") else {
            break;
        };
        let candidate = after[..end].trim();
        let valid = !candidate.is_empty()
            && candidate.len() <= 64
            && !candidate.starts_with('-')
            && !candidate.ends_with('-')
            && candidate
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if valid && !slugs.iter().any(|s| s == candidate) {
            slugs.push(candidate.to_string());
        }
        rest = &after[end + 2..];
    }
    slugs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_unique_valid_wiki_slugs() {
        let body = "See [[release-pipeline]] and [[signing-keys]], again [[release-pipeline]], ignore [[../escape]] and [[Upper]].";
        assert_eq!(
            extract_wiki_slugs(body),
            vec!["release-pipeline".to_string(), "signing-keys".to_string()]
        );
    }
}
