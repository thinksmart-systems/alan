//! Phase 2 Pre-install Capability Bill, Upgrade Permission-Diff, readable `/man` unified
//! diff viewer, and Agent-staged human review queue inside the `Quartermaster` Desktop Tile.

use nsh_core::prelude::*;

use crate::components::*;
use crate::state::Store;

use super::phase2_types::{
    CapabilityDiffDto, ManualFileDiffDto, RunnerPinningNoteDto, StagedPackageReviewDto,
};
use super::types::{CapabilityBillDto, InstalledPackageView};

pub(super) fn short_hash(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= 14 {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(14).collect();
        format!("{prefix}…")
    }
}

/// Prominent banner displayed inside the Package Inspector when a capability-expanding
/// upgrade is held awaiting explicit human re-approval.
pub(super) fn held_upgrade_banner(store: Store, pkg: &InstalledPackageView) -> View {
    if !pkg.status.upgrade_held {
        return view();
    }
    let pkg_id_approve = pkg.id.clone();
    let pkg_id_reject = pkg.id.clone();
    let pending = pkg.pending_upgrade.clone();
    let pending_id = pkg
        .status
        .pending_upgrade_id
        .clone()
        .or_else(|| pending.as_ref().map(|r| r.staged_id.clone()));
    let pending_sha = pending.as_ref().map(|r| r.tree_sha256.clone());
    let jump_id = pending_id.clone();

    let mut body_col = column()
        .gap(px(8.0))
        .child(
            row()
                .items_center()
                .gap(px(8.0))
                .child(
                    body("Upgrade Held · Capability Expansion Requires Review")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ink::wait),
                )
                .child(view().flex_1())
                .child(button_sized("Open Full Diff ↗", Tone::Plain, BtnSize::Xs, move || {
                    store.open_bound_quartermaster_review(jump_id.clone());
                })),
        )
        .child(small(
            "Runtime activation stays held on the previous revision until you review the Permission Diff and /man changes below and explicitly approve.",
        ));

    if let Some(review) = &pending {
        if let Some(diff) = &review.capability_diff {
            body_col = body_col.child(capability_diff_card(diff, &review.manual_diffs));
        }
        let approve_sid = pending_id.clone();
        let reject_sid = pending_id;
        let approve_sha = pending_sha;
        body_col = body_col.child(
            row()
                .gap(px(8.0))
                .child(view().flex_1())
                .child(button_sized(
                    "Reject Upgrade",
                    Tone::Danger,
                    BtnSize::Xs,
                    move || {
                        store.reject_quartermaster_upgrade(
                            pkg_id_reject.clone(),
                            reject_sid.clone(),
                        );
                    },
                ))
                .child(button_sized(
                    "Approve & Activate Upgrade",
                    Tone::Primary,
                    BtnSize::Xs,
                    move || {
                        store.approve_quartermaster_upgrade(
                            pkg_id_approve.clone(),
                            approve_sid.clone(),
                            approve_sha.clone(),
                        );
                    },
                )),
        );
    }

    view()
        .w_full()
        .p(px(12.0))
        .rounded(px(R_MD))
        .border_1()
        .border_color(ink::wait)
        .bg(ink::warn_wash)
        .child(body_col)
}

/// Top-level `Reviews` sub-view showing all staged remote installs (including Agent-staged
/// Yield requests) and held capability-expanding upgrades.
pub(super) fn render_reviews(store: Store) -> View {
    let reviews = computed(move || {
        store
            .quartermaster
            .with(|qm| qm.phase2.staged_reviews.clone())
    });
    let selected = computed(move || {
        store
            .quartermaster
            .with(|qm| qm.phase2.selected_review().cloned())
    });

    let left_rail = column()
        .w(px(284.0))
        .h_full()
        .flex_shrink_0()
        .gap(px(0.0))
        .bg(ink::sidebar)
        .child(
            row()
                .px(px(12.0))
                .py(px(10.0))
                .items_center()
                .gap(px(6.0))
                .child(section("Pending Reviews"))
                .child(view().flex_1())
                .child(caption(move || format!("{}", reviews.with(Vec::len)))),
        )
        .child(divider_h())
        .child(
            scroll().flex_1().min_h(px(0.0)).child(
                column()
                    .p(px(8.0))
                    .gap(px(4.0))
                    .child(when(
                        move || reviews.with(Vec::is_empty),
                        || {
                            view().p(px(10.0)).child(small(
                                "No staged remote packages or held upgrades waiting for review.",
                            ))
                        },
                    ))
                    .child(each(
                        move || reviews.get(),
                        |r: &StagedPackageReviewDto| (r.staged_id.clone(), r.tree_sha256.clone()),
                        move |item, _| {
                            let r = item.get();
                            let sid_sel = r.staged_id.clone();
                            let sid_click = r.staged_id.clone();
                            let mut badges = row().flex_wrap().gap(px(4.0));
                            if r.is_upgrade() {
                                badges = badges.child(tag_toned(
                                    "Held Upgrade",
                                    ink::wait,
                                    ink::warn_wash,
                                ));
                            } else {
                                badges = badges.child(tag_toned(
                                    "Staged Install",
                                    ink::accent,
                                    ink::accent_wash,
                                ));
                            }
                            if r.is_agent_requested() {
                                badges = badges.child(tag_toned(
                                    "Agent-staged",
                                    ink::wait,
                                    ink::warn_wash,
                                ));
                            }
                            if r.has_unpinned_runner() {
                                badges = badges.child(tag_toned(
                                    "unpinned_runner",
                                    ink::wait,
                                    ink::warn_wash,
                                ));
                            }
                            list_row(
                                move || {
                                    store.quartermaster.with(|qm| {
                                        qm.phase2.selected_review_id.as_deref()
                                            == Some(sid_sel.as_str())
                                    })
                                },
                                move || {
                                    store.quartermaster.update(|qm| {
                                        qm.phase2.selected_review_id = Some(sid_click.clone());
                                    });
                                },
                            )
                            .px(px(10.0))
                            .py(px(8.0))
                            .gap(px(4.0))
                            .child(
                                row()
                                    .gap(px(6.0))
                                    .child(
                                        body(r.display_ref())
                                            .font_weight(FontWeight::MEDIUM)
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .truncate(),
                                    )
                                    .child(caption(r.version.unwrap_or_else(|| "staged".into()))),
                            )
                            .child(badges)
                        },
                    )),
            ),
        );

    let detail_pane = column()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .gap(px(0.0))
        .child(
            scroll().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(
                column()
                    .w_full()
                    .p(px(20.0))
                    .gap(px(14.0))
                    .child(dynamic(move || match selected.get() {
                        Some(review) => render_review_detail(store, &review),
                        None => card()
                            .p(px(16.0))
                            .gap(px(6.0))
                            .child(title("Select a staged review"))
                            .child(small(
                                "Inspect Capability Bills, Upgrade Permission Diffs, and /man diffs before committing or activating any remote package.",
                            )),
                    })),
            ),
        );

    row()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .gap(px(0.0))
        .child(left_rail)
        .child(divider_v())
        .child(detail_pane)
}

fn render_review_detail(store: Store, review: &StagedPackageReviewDto) -> View {
    let is_upgrade = review.is_upgrade();
    let staged_id_approve = review.staged_id.clone();
    let staged_id_reject = review.staged_id.clone();
    let pkg_id_approve = review.package_id.clone();
    let pkg_id_reject = review.package_id.clone();
    let tree_sha = review.tree_sha256.clone();

    let mut header_badges = row().flex_wrap().gap(px(6.0));
    if is_upgrade {
        header_badges = header_badges.child(tag_toned("Held Upgrade", ink::wait, ink::warn_wash));
    } else {
        header_badges =
            header_badges.child(tag_toned("Staged Install", ink::accent, ink::accent_wash));
    }
    if review.is_agent_requested() {
        header_badges = header_badges.child(tag_toned(
            "Requested by Agent · Human Approval Required",
            ink::wait,
            ink::warn_wash,
        ));
    }
    if review.has_unpinned_runner() {
        header_badges =
            header_badges.child(tag_toned("unpinned_runner", ink::wait, ink::warn_wash));
    }

    let mut col = column()
        .gap(px(14.0))
        .child(
            column()
                .gap(px(6.0))
                .child(display(review.display_ref()))
                .child(header_badges)
                .child(mono_small(format!(
                    "staged_id={} · tap={} · version={} · tree={} · signer={}",
                    review.staged_id,
                    review.tap.as_deref().unwrap_or("local"),
                    review.version.as_deref().unwrap_or("unversioned"),
                    short_hash(&review.tree_sha256),
                    review.signer_key_id.as_deref().unwrap_or("unsigned"),
                ))),
        )
        .child(capability_bill_card(
            &review.capability_bill,
            &review.pinning_notes,
        ));

    if let Some(diff) = &review.capability_diff {
        col = col.child(capability_diff_card(diff, &review.manual_diffs));
    } else if !review.manual_diffs.is_empty() {
        col = col.child(manual_diffs_card(&review.manual_diffs));
    }

    col.child(
        row()
            .gap(px(8.0))
            .pt(px(6.0))
            .child(view().flex_1())
            .child(button_sized(
                "Reject",
                Tone::Danger,
                BtnSize::Sm,
                move || {
                    if is_upgrade {
                        store.reject_quartermaster_upgrade(
                            pkg_id_reject.clone(),
                            Some(staged_id_reject.clone()),
                        );
                    } else {
                        store.reject_quartermaster_staged(staged_id_reject.clone());
                    }
                },
            ))
            .child(button_sized(
                if is_upgrade {
                    "Approve Upgrade"
                } else {
                    "Approve & Install to Catalog"
                },
                Tone::Primary,
                BtnSize::Sm,
                move || {
                    let expected = (!tree_sha.is_empty()).then(|| tree_sha.clone());
                    if is_upgrade {
                        store.approve_quartermaster_upgrade(
                            pkg_id_approve.clone(),
                            Some(staged_id_approve.clone()),
                            expected,
                        );
                    } else {
                        store.approve_quartermaster_staged(staged_id_approve.clone(), expected);
                    }
                },
            )),
    )
}

/// Deterministic pre-install Capability Bill summary card.
pub(super) fn capability_bill_card(
    bill: &CapabilityBillDto,
    pinning_notes: &[RunnerPinningNoteDto],
) -> View {
    let mut facets_row = row().flex_wrap().gap(px(4.0));
    for tag in &bill.facet_tags {
        facets_row = facets_row.child(tag_toned(tag.clone(), ink::accent, ink::accent_wash));
    }
    if bill.risk_flags.iter().any(|f| f == "unpinned_runner") {
        facets_row = facets_row.child(tag_toned("unpinned_runner", ink::wait, ink::warn_wash));
    }

    let domains = if bill.network_domains.is_empty() {
        if bill.allow_network {
            "Network declared (no domain allowlist)".to_string()
        } else {
            "Offline (confined)".to_string()
        }
    } else {
        bill.network_domains.join(", ")
    };
    let secrets = if bill.required_secrets.is_empty() {
        "None".to_string()
    } else {
        bill.required_secrets
            .iter()
            .map(|s| {
                if s.env.is_empty() {
                    s.credential_id.clone()
                } else {
                    format!("{} ({})", s.credential_id, s.env)
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let access = if bill.requested_access.is_empty() {
        "none".to_string()
    } else {
        bill.requested_access.clone()
    };

    let mut card_col = card()
        .p(px(14.0))
        .gap(px(8.0))
        .child(body("Capability Bill").font_weight(FontWeight::SEMIBOLD))
        .child(facets_row)
        .child(caption(format!("Requested mount access: {access}")))
        .child(caption(format!("Outbound network: {domains}")))
        .child(caption(format!("Required Host Store secrets: {secrets}")));

    if !bill.mount_paths.is_empty() {
        card_col = card_col.child(mono_small(format!(
            "Mounts: {}",
            bill.mount_paths.join(", ")
        )));
    }
    if !bill.command_paths.is_empty() {
        card_col = card_col.child(mono_small(format!(
            "Commands: {}",
            bill.command_paths.join(", ")
        )));
    }
    if !pinning_notes.is_empty() {
        let mut notes = column().gap(px(4.0));
        for note in pinning_notes {
            let status = if note.pinned {
                format!(
                    "Pinned {} ({}) -> {}",
                    note.runner,
                    note.package_spec,
                    note.pinned_version.as_deref().unwrap_or("exact")
                )
            } else {
                format!(
                    "Unpinned {} ({}): {}",
                    note.runner, note.package_spec, note.warning
                )
            };
            notes = notes.child(small(status).text_color(if note.pinned {
                ink::muted
            } else {
                ink::wait
            }));
        }
        card_col = card_col.child(notes);
    }

    card_col
}

/// Highlighted Upgrade Permission Diff + readable `/man` unified diffs.
pub(super) fn capability_diff_card(
    diff: &CapabilityDiffDto,
    manual_diffs: &[ManualFileDiffDto],
) -> View {
    let mut col = card().p(px(14.0)).gap(px(8.0)).child(
        row()
            .items_center()
            .gap(px(8.0))
            .child(body("Upgrade Permission Diff").font_weight(FontWeight::SEMIBOLD))
            .child(if diff.expands_authority {
                tag_toned("Expands Authority", ink::wait, ink::warn_wash)
            } else {
                tag_toned("No Expansion", ink::run, ink::run_wash)
            }),
    );

    if !diff.expansion_reasons.is_empty() {
        for reason in &diff.expansion_reasons {
            col = col.child(small(format!("+ {reason}")).text_color(ink::wait));
        }
    }
    if !diff.added_facets.is_empty() {
        col = col.child(
            small(format!("+ Added facets: {}", diff.added_facets.join(", ")))
                .text_color(ink::wait),
        );
    }
    if !diff.added_commands.is_empty() {
        col = col.child(
            small(format!(
                "+ Added commands: {}",
                diff.added_commands.join(", ")
            ))
            .text_color(ink::wait),
        );
    }
    if !diff.added_mounts.is_empty() {
        col = col.child(
            small(format!("+ Added mounts: {}", diff.added_mounts.join(", ")))
                .text_color(ink::wait),
        );
    }
    if !diff.added_network_domains.is_empty() || diff.network_enabled {
        let detail = if diff.added_network_domains.is_empty() {
            "+ Outbound network enabled".to_string()
        } else {
            format!(
                "+ Added network_domains: {}",
                diff.added_network_domains.join(", ")
            )
        };
        col = col.child(small(detail).text_color(ink::wait));
    }
    if !diff.added_secrets.is_empty() {
        let names = diff
            .added_secrets
            .iter()
            .map(|s| s.credential_id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        col = col.child(small(format!("+ Added required_secrets: {names}")).text_color(ink::wait));
    }
    if diff.access_escalated {
        col = col.child(
            small(format!(
                "+ Mount access escalated: {} -> {}",
                diff.old_requested_access.as_deref().unwrap_or("read_only"),
                diff.new_requested_access.as_deref().unwrap_or("read_write"),
            ))
            .text_color(ink::wait),
        );
    }
    if !diff.added_risk_flags.is_empty() {
        col = col.child(
            small(format!(
                "+ Added risk_flags: {}",
                diff.added_risk_flags.join(", ")
            ))
            .text_color(ink::wait),
        );
    }

    if !manual_diffs.is_empty() {
        col = col
            .child(divider_h())
            .child(manual_diffs_card(manual_diffs));
    }
    col
}

const INITIAL_DIFF_LINES: usize = 120;

/// Returns `(visible_lines, total_lines)` for a manual unified diff; never silently drops lines
/// when `expanded` is `true` or when the diff fits within `INITIAL_DIFF_LINES`.
pub(super) fn visible_diff_lines(diff: &str, expanded: bool) -> (Vec<&str>, usize) {
    let all: Vec<&str> = diff.lines().collect();
    let total = all.len();
    if expanded || total <= INITIAL_DIFF_LINES {
        (all, total)
    } else {
        (all.into_iter().take(INITIAL_DIFF_LINES).collect(), total)
    }
}

fn manual_diffs_card(manual_diffs: &[ManualFileDiffDto]) -> View {
    let mut col = column()
        .gap(px(8.0))
        .child(body("/man Manual Diffs").font_weight(FontWeight::SEMIBOLD));
    for m in manual_diffs {
        let expanded = signal(false);
        let diff_text = m.unified_diff.clone();
        let total_lines = m.unified_diff.lines().count();
        let truncated_by_default = total_lines > INITIAL_DIFF_LINES;
        let diff_body = dynamic(move || {
            let is_exp = expanded.get();
            let (lines, total) = visible_diff_lines(&diff_text, is_exp);
            let mut lines_col = column().gap(px(1.0));
            for line in lines {
                let color = if line.starts_with('+') && !line.starts_with("+++") {
                    ink::run
                } else if line.starts_with('-') && !line.starts_with("---") {
                    ink::danger
                } else if line.starts_with("@@") {
                    ink::accent
                } else {
                    ink::muted
                };
                lines_col = lines_col.child(mono_small(line.to_string()).text_color(color));
            }
            if truncated_by_default {
                let notice = if is_exp {
                    format!("Showing all {total} lines")
                } else {
                    format!("Showing {INITIAL_DIFF_LINES} of {total} lines")
                };
                let btn_label = if is_exp {
                    "Collapse diff".to_string()
                } else {
                    format!("Show all {total} lines")
                };
                lines_col = lines_col.child(
                    row()
                        .pt(px(6.0))
                        .items_center()
                        .gap(px(8.0))
                        .child(caption(notice))
                        .child(button_sized(
                            btn_label,
                            Tone::Plain,
                            BtnSize::Xs,
                            move || {
                                expanded.set(!is_exp);
                            },
                        )),
                );
            }
            lines_col
        });
        col = col.child(
            column()
                .p(px(8.0))
                .gap(px(4.0))
                .rounded(px(R_SM))
                .bg(ink::well)
                .child(
                    row()
                        .gap(px(8.0))
                        .child(mono_small(m.path.clone()))
                        .child(caption(format!(
                            "{} (+{} -{})",
                            m.status, m.added_lines, m.removed_lines
                        ))),
                )
                .child(diff_body),
        );
    }
    col
}

#[cfg(test)]
mod diff_viewer_tests {
    use super::*;

    #[test]
    fn manual_diff_viewer_exposes_lines_beyond_120_when_expanded() {
        let diff: String = (1..=160)
            .map(|i| format!("+line-{i:03}-content"))
            .collect::<Vec<_>>()
            .join("\n");

        let (collapsed, total) = visible_diff_lines(&diff, false);
        assert_eq!(total, 160);
        assert_eq!(collapsed.len(), INITIAL_DIFF_LINES);
        assert!(!collapsed.contains(&"+line-150-content"));

        let (expanded, total_exp) = visible_diff_lines(&diff, true);
        assert_eq!(total_exp, 160);
        assert_eq!(expanded.len(), 160);
        assert_eq!(expanded[149], "+line-150-content");

        // Ensure `manual_diffs_card` renders cleanly with >120-line diffs.
        let dto = ManualFileDiffDto {
            path: "skill/SKILL.md".into(),
            status: "modified".into(),
            unified_diff: diff,
            added_lines: 160,
            removed_lines: 0,
        };
        let (mut harness, ()) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(move || (manual_diffs_card(&[dto]), ()));
        harness.flush_tasks();
    }
}
