//! Unified Docked Activity Shelf (Zone 0) fused directly above the live Composer.
//!
//! Renders at `0px` with zero chrome when all slots are idle. When active, stacks
//! sections in strict priority order separated by `1px` hairlines:
//! 1. Needs You (pending approval / question cards)
//! 2. Delegation (external agent control handoff)
//! 3. Plan (collapsible progress strip)
//! 4. Changed files (`/mnt/branch` diff summary, persistent across turns)
//! 5. Queue & parked drafts (interactive queue + missed-steer recovery)
//! 6. Morning Brief (collapsed single-line expandable capsule)

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BranchDiffSummary {
    pub boot_key: String,
    pub files: usize,
    pub added: usize,
    pub removed: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShelfSlot {
    NeedsYou,
    Delegation,
    Plan,
    Diff,
    Queue,
    MorningBrief,
}

pub(super) fn plan_summary(steps: &[PlanStep]) -> (usize, usize, Option<String>) {
    let total = steps.len();
    let done = steps.iter().filter(|s| s.status == "completed").count();
    let active = steps
        .iter()
        .find(|s| s.status == "in_progress")
        .or_else(|| steps.iter().find(|s| s.status != "completed"))
        .map(|s| preview(&s.content, 56));
    (done, total, active)
}

pub(super) fn branch_diff_summary(i: &Instance) -> Option<BranchDiffSummary> {
    if i.link != Link::Live || !i.snap_current() || i.snap.child_issue.is_some() {
        return None;
    }
    let branches: Vec<&BranchInfo> = i.snap.branches.iter().filter(|b| b.has_diff()).collect();
    if branches.is_empty() {
        return None;
    }
    let mut files = 0usize;
    let mut added = 0usize;
    let mut removed = 0usize;
    for b in &branches {
        if !b.changed_files.is_empty() {
            files += b.changed_files.len();
        } else {
            let header_files = b
                .diff_lines
                .iter()
                .filter(|l| l.starts_with("diff --git "))
                .count();
            files += header_files.max(1);
        }
        for line in &b.diff_lines {
            if line.starts_with('+') && !line.starts_with("+++") {
                added += 1;
            } else if line.starts_with('-') && !line.starts_with("---") {
                removed += 1;
            }
        }
    }
    Some(BranchDiffSummary {
        boot_key: i.key().to_string(),
        files,
        added,
        removed,
    })
}

pub(super) fn active_slots(
    needs_you: bool,
    delegation: bool,
    plan: bool,
    diff: bool,
    queue_or_parked: bool,
    morning_brief: bool,
) -> Vec<ShelfSlot> {
    let mut slots = Vec::with_capacity(6);
    if needs_you {
        slots.push(ShelfSlot::NeedsYou);
    }
    if delegation {
        slots.push(ShelfSlot::Delegation);
    }
    if plan {
        slots.push(ShelfSlot::Plan);
    }
    if diff {
        slots.push(ShelfSlot::Diff);
    }
    if queue_or_parked {
        slots.push(ShelfSlot::Queue);
    }
    if morning_brief {
        slots.push(ShelfSlot::MorningBrief);
    }
    slots
}

fn shelf_divider(show: impl Fn() -> bool + 'static) -> impl IntoElement {
    when(show, divider_h)
}

fn plan_section(steps: Memo<Vec<PlanStep>>) -> View {
    let expanded = signal(false);
    column()
        .gap(px(0.))
        .child(
            row()
                .h(px(30.))
                .px(px(10.))
                .gap(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(ink::hover()))
                .on_press(move || expanded.update(|v| *v = !*v))
                .child(
                    small("Plan")
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ink::text),
                )
                .child(caption(move || {
                    let (done, total, _) = steps.with(|s| plan_summary(s));
                    format!("·  {done}/{total}")
                }))
                .child(
                    view().flex_1().min_w(px(0.)).child(
                        small(move || {
                            steps
                                .with(|s| plan_summary(s).2)
                                .map(|step| format!("·  {step}"))
                                .unwrap_or_default()
                        })
                        .truncate(),
                    ),
                )
                .child(dynamic(move || {
                    symbol_sized(
                        if expanded.get() {
                            include_str!("../../assets/iconmcp/chevron-up.path")
                        } else {
                            include_str!("../../assets/iconmcp/chevron-down.path")
                        },
                        12.,
                        ink::muted,
                    )
                })),
        )
        .child(when(
            move || expanded.get(),
            move || {
                scroll()
                    .max_h(px(160.))
                    .child(column().px(px(10.)).pb(px(8.)).gap(px(4.)).child(each(
                        move || steps.get(),
                        |s: &PlanStep| (s.status.clone(), s.content.clone()),
                        |step, _| {
                            let s = step.get();
                            let status_color = match s.status.as_str() {
                                "completed" => ink::run,
                                "in_progress" => ink::accent,
                                _ => ink::faint,
                            };
                            row()
                                .gap(px(6.))
                                .items_start()
                                .child(
                                    small(plan_glyph(&s.status))
                                        .text_color(status_color)
                                        .flex_shrink_0(),
                                )
                                .child(small(s.content).text_color(if s.status == "completed" {
                                    ink::muted
                                } else {
                                    ink::text
                                }))
                        },
                    )))
            },
        ))
}

fn diff_section(store: Store, diff: Memo<Option<BranchDiffSummary>>) -> impl IntoElement {
    when(
        move || diff.with(Option::is_some),
        move || {
            let chrome = crate::platform_chrome::PlatformChrome::current();
            let shortcut = chrome.mod_key("D");
            row()
                .h(px(30.))
                .px(px(10.))
                .gap(px(6.))
                .child(symbol_sized(
                    include_str!("../../assets/iconmcp/file-code.path"),
                    13.,
                    ink::muted,
                ))
                .child(mono_small("/mnt/branch").text_color(ink::text))
                .child(small(move || {
                    diff.with(|opt| {
                        let Some(d) = opt else {
                            return String::new();
                        };
                        let noun = if d.files == 1 { "file" } else { "files" };
                        if d.added > 0 || d.removed > 0 {
                            format!("·  {} {noun} changed  +{} -{}", d.files, d.added, d.removed)
                        } else {
                            format!("·  {} {noun} changed", d.files)
                        }
                    })
                }))
                .child(view().flex_1())
                .child(button_sized(
                    format!("View diff  {shortcut}"),
                    Tone::Quiet,
                    BtnSize::Xs,
                    move || {
                        if let Some(d) = diff.get_untracked() {
                            store.open_tile(crate::desktop::Target::Diff(d.boot_key), false);
                        }
                    },
                ))
        },
    )
}

fn parked_drafts_row(store: Store) -> impl IntoElement {
    when(
        move || store.parked_count() > 0,
        move || {
            row()
                .h(px(30.))
                .px(px(10.))
                .gap(px(8.))
                .child(
                    view().flex_1().min_w(px(0.)).child(
                        caption(move || {
                            if let Some(text) = store.missed_steer_preview() {
                                format!("Steer not delivered · {text}")
                            } else {
                                format!("Saved drafts · {}", store.parked_count())
                            }
                        })
                        .truncate(),
                    ),
                )
                .child(button_sized(
                    move || {
                        if store.missed_steer_preview().is_some() {
                            "Restore draft"
                        } else {
                            "Next draft"
                        }
                    },
                    Tone::Quiet,
                    BtnSize::Xs,
                    move || store.next_draft(),
                ))
        },
    )
}

fn morning_brief_capsule(store: Store) -> View {
    let expanded = signal(false);
    column()
        .gap(px(0.))
        .child(
            row()
                .h(px(30.))
                .px(px(10.))
                .gap(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(ink::hover()))
                .on_press(move || expanded.update(|v| *v = !*v))
                .child(
                    small("Morning Brief")
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ink::text),
                )
                .child(
                    view().flex_1().min_w(px(0.)).child(
                        caption(move || {
                            let domain = store.active_memory_domain();
                            store
                                .due_memory_brief(&domain)
                                .and_then(|r| r.brief)
                                .map(|b| {
                                    let count = b.highlights.len();
                                    let noun = if count == 1 {
                                        "highlight"
                                    } else {
                                        "highlights"
                                    };
                                    format!("·  {count} {noun}")
                                })
                                .unwrap_or_default()
                        })
                        .truncate(),
                    ),
                )
                .child(button_sized(
                    "Dismiss",
                    Tone::Quiet,
                    BtnSize::Xs,
                    move || {
                        expanded.set(false);
                        store.dismiss_memory_brief(store.active_memory_domain());
                    },
                ))
                .child(dynamic(move || {
                    symbol_sized(
                        if expanded.get() {
                            include_str!("../../assets/iconmcp/chevron-up.path")
                        } else {
                            include_str!("../../assets/iconmcp/chevron-down.path")
                        },
                        12.,
                        ink::muted,
                    )
                })),
        )
        .child(when(
            move || expanded.get(),
            move || {
                scroll()
                    .max_h(px(220.))
                    .child(view().px(px(8.)).pb(px(6.)).child(
                        crate::settings::memory::morning_brief_card(store, move || {
                            store.active_memory_domain()
                        }),
                    ))
            },
        ))
}

/// Renders the Unified Docked Activity Shelf fused above `composer_frame`.
/// Returns empty (`0px`, zero chrome) when all 6 slots are idle.
pub(super) fn render(store: Store) -> impl IntoElement {
    effect(move || {
        store.refresh_memory_brief(store.active_memory_domain());
    });

    let plan_steps = computed(move || {
        store
            .with_focused(|i| i.snap.plan.clone())
            .unwrap_or_default()
    });
    let diff = computed(move || store.with_focused(branch_diff_summary).flatten());

    let has_needs_you = move || store.current_inline_attention().is_some();
    let has_delegation = move || crate::desktop::delegation::control_item(store).is_some();
    let has_plan = move || !plan_steps.with(Vec::is_empty);
    let has_diff = move || diff.with(Option::is_some);
    let has_queue_or_parked =
        move || crate::submissions::has_shelf_queue(store) || store.parked_count() > 0;
    let has_brief = move || {
        let domain = store.active_memory_domain();
        store.due_memory_brief(&domain).is_some()
    };

    let any_active = move || {
        !active_slots(
            has_needs_you(),
            has_delegation(),
            has_plan(),
            has_diff(),
            has_queue_or_parked(),
            has_brief(),
        )
        .is_empty()
    };

    when(any_active, move || {
        column()
            .mx(px(8.))
            .gap(px(0.))
            .rounded_t(px(12.))
            .border_1()
            .border_b(px(0.))
            .border_color(ink::line)
            .bg(ink::sidebar)
            .overflow_hidden()
            // 1. Needs You — single paged inline decision flat inside the shelf
            .child(when(has_needs_you, move || {
                column().child(each(
                    move || {
                        store
                            .current_inline_attention()
                            .into_iter()
                            .collect::<Vec<_>>()
                    },
                    |(idx, total, a)| format!("{idx}/{total}:{}", a.identity()),
                    move |item, _| {
                        let (idx, total, att) = item.get();
                        crate::decision::render_inline(store, att, Some((idx, total)))
                    },
                ))
            }))
            // 2. Delegation
            .child(shelf_divider(move || has_delegation() && has_needs_you()))
            .child(when(has_delegation, move || {
                crate::desktop::delegation::control_row(store)
            }))
            // 3. Plan
            .child(shelf_divider(move || {
                has_plan() && (has_needs_you() || has_delegation())
            }))
            .child(when(has_plan, move || plan_section(plan_steps)))
            // 4. Changed Files / `/mnt/branch` Diff
            .child(shelf_divider(move || {
                has_diff() && (has_needs_you() || has_delegation() || has_plan())
            }))
            .child(diff_section(store, diff))
            // 5. Queue & Parked Drafts
            .child(shelf_divider(move || {
                has_queue_or_parked()
                    && (has_needs_you() || has_delegation() || has_plan() || has_diff())
            }))
            .child(when(
                move || crate::submissions::has_shelf_queue(store),
                move || crate::submissions::queue_shelf_section(store),
            ))
            .child(shelf_divider(move || {
                crate::submissions::has_shelf_queue(store) && store.parked_count() > 0
            }))
            .child(parked_drafts_row(store))
            // 6. Morning Brief capsule
            .child(shelf_divider(move || {
                has_brief()
                    && (has_needs_you()
                        || has_delegation()
                        || has_plan()
                        || has_diff()
                        || has_queue_or_parked())
            }))
            .child(when(has_brief, move || morning_brief_capsule(store)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelf_is_empty_when_idle_and_orders_slots_by_strict_priority() {
        assert!(active_slots(false, false, false, false, false, false).is_empty());
        assert_eq!(
            active_slots(true, true, true, true, true, true),
            vec![
                ShelfSlot::NeedsYou,
                ShelfSlot::Delegation,
                ShelfSlot::Plan,
                ShelfSlot::Diff,
                ShelfSlot::Queue,
                ShelfSlot::MorningBrief,
            ]
        );
        assert_eq!(
            active_slots(false, false, true, true, false, true),
            vec![ShelfSlot::Plan, ShelfSlot::Diff, ShelfSlot::MorningBrief]
        );
    }

    #[test]
    fn plan_summary_reports_progress_and_active_step() {
        let steps = vec![
            PlanStep {
                content: "Audit composer".into(),
                status: "completed".into(),
            },
            PlanStep {
                content: "Build unified shelf".into(),
                status: "in_progress".into(),
            },
            PlanStep {
                content: "Run visual QA".into(),
                status: "pending".into(),
            },
        ];
        let (done, total, active) = plan_summary(&steps);
        assert_eq!(done, 1);
        assert_eq!(total, 3);
        assert_eq!(active.as_deref(), Some("Build unified shelf"));
    }

    #[test]
    fn branch_diff_summary_persists_while_turn_is_running() {
        let mut inst = crate::agent_bridge::tests::mock_live_instance("b1", "/agent/1", "/agent/1");
        assert_eq!(branch_diff_summary(&inst), None);

        inst.snap.activity = Activity::Running;
        inst.snap.branches.push(BranchInfo {
            name: "work".into(),
            root: Some("/mnt/branch".into()),
            delivery: crate::model::Delivery::Prepared,
            status: "dirty".into(),
            base: None,
            backing_kind: None,
            workspace_ref: None,
            summary: None,
            diff_summary: None,
            checks_summary: None,
            changed_files: vec![
                crate::model::ChangedFile {
                    kind: "M".into(),
                    path: "src/a.rs".into(),
                },
                crate::model::ChangedFile {
                    kind: "A".into(),
                    path: "src/b.rs".into(),
                },
            ],
            diff_lines: vec![
                "--- a/src/a.rs".into(),
                "+++ b/src/a.rs".into(),
                "+let x = 1;".into(),
                "+let y = 2;".into(),
                "-let z = 0;".into(),
            ],
        });
        assert_eq!(
            branch_diff_summary(&inst),
            Some(BranchDiffSummary {
                boot_key: "b1".into(),
                files: 2,
                added: 2,
                removed: 1,
            })
        );
    }
}
