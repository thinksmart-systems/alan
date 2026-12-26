//! Morning Brief card and `[[slug]]` wiki link extraction shared with the Memory Desktop Tile.

use nsh_core::prelude::*;

use crate::components::*;
use crate::state::Store;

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
                            move || store.open_memory_for(domain()),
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
