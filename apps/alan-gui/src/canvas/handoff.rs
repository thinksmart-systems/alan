use super::*;

pub(super) fn is_read_only_action(name: &str) -> bool {
    const RO: &[&str] = &[
        "read",
        "read_file",
        "cat",
        "ls",
        "list",
        "list_dir",
        "glob",
        "grep",
        "find",
        "search",
        "stat",
        "inspect",
        "view",
        "git_status",
        "git_diff",
        "git_log",
    ];
    RO.contains(&name.trim().to_ascii_lowercase().as_str())
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ActionGroup {
    pub(super) id: String,
    pub(super) read_only: bool,
    pub(super) items: Vec<ActionReceipt>,
}

pub(super) fn action_group_key(entry: &(String, ActionGroup)) -> (String, String, u64) {
    let (scope, g) = entry;
    (scope.clone(), g.id.clone(), content_hash(g))
}

pub(super) fn group_actions(actions: Vec<ActionReceipt>) -> Vec<ActionGroup> {
    let mut groups: Vec<ActionGroup> = Vec::new();
    for action in actions {
        let ro = action.succeeded() && is_read_only_action(&action.name);
        if let Some(last) = groups.last_mut()
            && last.read_only == ro
        {
            last.items.push(action);
            continue;
        }
        groups.push(ActionGroup {
            id: action.id.clone(),
            read_only: ro,
            items: vec![action],
        });
    }
    groups
}

fn disclosure(
    label: impl IntoReactive<SharedString>,
    open: impl Fn() -> bool + 'static,
    toggle: impl Fn() + 'static,
) -> View {
    row()
        .h(px(28.))
        .px(px(8.))
        .gap(px(4.))
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .on_press(toggle)
        .child(small(label))
        .child(dynamic(move || {
            symbol_sized(
                if open() {
                    include_str!("../../assets/iconmcp/chevron-down.path")
                } else {
                    include_str!("../../assets/iconmcp/chevron-right.path")
                },
                12.,
                ink::muted,
            )
        }))
}

/// Adjacent read-only tool actions collapse into concise `Action Summary` disclosures.
pub(super) fn actions(store: Store) -> View {
    let expanded_group = signal::<Option<String>>(None);
    let groups = computed(move || {
        store
            .with_focused(|i| {
                let scope = format!("{}|{}", i.key(), i.agent_path());
                let snap = &i.snap;
                let inline = snap.messages.iter().filter_map(|m| m.output.as_ref());
                let raw = snap
                    .actions
                    .iter()
                    .filter(|a| a.in_current_turn)
                    .filter(|a| !inline.clone().any(|(id, _, _)| id == &a.id))
                    .filter(|a| !snap.completed.iter().any(|item| item.action_id == a.id))
                    .cloned()
                    .collect();
                group_actions(raw)
                    .into_iter()
                    .map(|g| (scope.clone(), g))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });

    view().child(when(
        move || !groups.with(Vec::is_empty),
        move || {
            column().gap(px(6.0)).child(each(
                move || groups.get(),
                action_group_key,
                move |item, _| {
                    let (scope, g) = item.get();
                    let gid = format!("{scope}|{}", g.id);
                    let toggle_gid = gid.clone();
                    let is_ro = g.read_only;
                    let running = g.items.iter().filter(|a| a.running()).count();
                    let failed = g.items.iter().filter(|a| a.failed()).count();
                    let label = if failed > 0 {
                        if g.items.len() == 1 {
                            format!("Failed · {}", preview(&g.items[0].title, 48))
                        } else {
                            format!("{} actions · {failed} failed", g.items.len())
                        }
                    } else if is_ro {
                        format!(
                            "Read {} {}",
                            g.items.len(),
                            if g.items.len() == 1 { "item" } else { "items" }
                        )
                    } else if running > 0 {
                        format!("{} actions · {running} running", g.items.len())
                    } else {
                        format!(
                            "{} {}",
                            g.items.len(),
                            if g.items.len() == 1 {
                                "action"
                            } else {
                                "actions"
                            }
                        )
                    };
                    let link = tape_view::action_link(store, scope, g.id);
                    let items_for_list = g.items;
                    let is_open = move || expanded_group.get().as_deref() == Some(gid.as_str());
                    column()
                        .gap(px(4.0))
                        .child(
                            row()
                                .child(disclosure(label, is_open.clone(), move || {
                                    expanded_group.update(|cur| {
                                        *cur = (cur.as_ref() != Some(&toggle_gid))
                                            .then(|| toggle_gid.clone());
                                    });
                                }))
                                .child(link),
                        )
                        .child(when(is_open, move || {
                            let mut inner = column().gap(px(3.0)).pl(px(13.)).py(px(2.));
                            for a in &items_for_list {
                                let failed = a.failed();
                                let mut step = row().gap(px(8.0)).items_center().child(
                                    small(a.title.clone())
                                        .min_w(px(0.))
                                        .truncate()
                                        .text_color(if failed { ink::danger } else { ink::muted }),
                                );
                                if let Some((added, removed)) = a.diff_stats {
                                    if added > 0 {
                                        step = step.child(
                                            mono_small(format!("+{added}")).text_color(ink::run),
                                        );
                                    }
                                    if removed > 0 {
                                        step = step.child(
                                            mono_small(format!("−{removed}"))
                                                .text_color(ink::danger),
                                        );
                                    }
                                }
                                step = step.child(view().flex_1()).child(
                                    caption(a.status.clone()).text_color(if failed {
                                        ink::danger
                                    } else {
                                        ink::faint
                                    }),
                                );
                                inner = inner.child(step);
                            }
                            tactile::reveal(inner, 0.0, -4.0, None, tactile::EXPAND_MS, true)
                        }))
                },
            ))
        },
    ))
}

pub(super) fn has_completed_work(i: &Instance) -> bool {
    let t = &i.snap.telemetry;
    i.snap.messages.iter().any(|m| m.role == Role::Assistant)
        || !i.snap.branches.is_empty()
        || !i.snap.actions.is_empty()
        || t.turns.is_some_and(|n| n > 0)
        || t.tool_count.is_some_and(|n| n > 0)
        || !t.executed_commands.is_empty()
}

pub(super) fn is_check_or_test_command(cmd: &str) -> bool {
    // Only label simple invocations. A successful compound shell script
    // says nothing about an individual check it mentioned or recovered from.
    if !cmd
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" -_./:=".contains(&b))
    {
        return false;
    }
    let mut args = cmd.split_ascii_whitespace();
    matches!(
        (args.next(), args.next()),
        (Some("cargo"), Some("test" | "check" | "clippy"))
            | (
                Some("just" | "make"),
                Some("test" | "check" | "lint" | "quality")
            )
            | (Some("npm" | "pnpm" | "yarn" | "go" | "swift"), Some("test"))
            | (Some("pytest" | "vitest" | "jest"), _)
    )
}

pub(super) fn normalize_check_command(cmd: &str) -> String {
    cmd.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn collect_proof_chips(
    branches: &[BranchInfo],
    actions: &[ActionReceipt],
) -> Vec<String> {
    let mut proofs = Vec::new();
    if let Some(b) = crate::model::selected_candidate(branches)
        && let Some(checks) = &b.checks_summary
    {
        for part in checks.split(['·', ';', '\n']) {
            let trimmed = part.trim();
            if !trimmed.is_empty()
                && is_passing_branch_check(trimmed)
                && !proofs.iter().any(|p| p == trimmed)
            {
                proofs.push(trimmed.to_string());
            }
        }
    }

    if !branches.is_empty() {
        proofs.truncate(4);
        return proofs;
    }

    // Track current-turn check outcomes chronologically so a newer non-ok result
    // invalidates any earlier ok result for the same check command.
    let mut latest_checks: Vec<(String, String)> = Vec::new();
    for a in actions.iter().filter(|a| a.in_current_turn) {
        let Some(cmd) = a
            .command
            .as_deref()
            .filter(|cmd| is_check_or_test_command(cmd))
        else {
            if !is_read_only_action(&a.name) {
                latest_checks.clear();
            }
            continue;
        };
        let key = normalize_check_command(cmd);
        latest_checks.retain(|(existing, _)| existing != &key);
        if a.succeeded() {
            latest_checks.push((key, preview(cmd, 36)));
        }
    }
    for (_, short) in latest_checks {
        if !proofs.iter().any(|p| p == &short) {
            proofs.push(short);
        }
    }
    proofs.truncate(4);
    proofs
}

pub(super) fn telemetry_cells(t: &TurnTelemetry) -> Vec<(&'static str, String)> {
    [
        ("elapsed", t.elapsed_ms.map(compact_ms)),
        ("turn in", t.input_tokens.map(compact_tokens)),
        ("turn out", t.output_tokens.map(compact_tokens)),
        ("turn cache", t.cache_tokens.map(compact_tokens)),
        ("turn cost", t.cost_usd.map(compact_cost)),
        ("turns", t.turns.map(|v| v.to_string())),
        ("tools", t.tool_count.map(|v| v.to_string())),
        ("backing", t.isolation.map(|iso| iso.label().to_string())),
    ]
    .into_iter()
    .filter_map(|(k, v)| v.map(|val| (k, val)))
    .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct HandoffReceiptData {
    pub(super) source_key: String,
    pub(super) tape_hash: u64,
    pub(super) agent_path: String,
    pub(super) activity: Activity,
    pub(super) proofs: Vec<String>,
    pub(super) branch: Option<BranchInfo>,
    pub(super) has_changes: bool,
    pub(super) cells: Vec<(&'static str, String)>,
    pub(super) commands: Vec<String>,
    pub(super) provenance: Option<alan_agent_protocol::UiGenerationProvenance>,
    pub(super) can_rollback: bool,
}

pub(super) fn build_handoff_receipt(i: &Instance, has_live: bool) -> Option<HandoffReceiptData> {
    if i.link != Link::Live
        || !i.snap_current()
        || i.snap.child_issue.is_some()
        || !matches!(i.snap.activity, Activity::Idle | Activity::Paused)
        || has_live
        || user_messages(i) == 0
        || !has_completed_work(i)
    {
        return None;
    }
    if i.snap.messages.last().is_some_and(|m| m.output.is_some())
        && crate::model::selected_candidate(&i.snap.branches).is_none()
    {
        return None;
    }
    let primary_branch = crate::model::selected_candidate(&i.snap.branches).cloned();
    let proofs = collect_proof_chips(&i.snap.branches, &i.snap.actions);
    let mut cells = telemetry_cells(&i.snap.telemetry);
    if let Some(prov) = &i.snap.last_generation
        && let Some(from) = crate::settings::routing::provenance_fallback_origin(prov)
    {
        cells.push(("fallback from", from));
    }
    let commands = i.snap.telemetry.executed_commands.clone();
    let can_rollback = i
        .snap
        .tape_frames
        .iter()
        .any(|f| f.kind == crate::model::TapeKind::Input && f.rollback_turns.is_some());
    Some(HandoffReceiptData {
        tape_hash: i.snap.tape_hash,
        source_key: i.key().to_string(),
        agent_path: i.agent_path(),
        activity: i.snap.activity,
        proofs,
        branch: primary_branch,
        has_changes: i.snap.branches.iter().any(BranchInfo::has_diff),
        cells,
        commands,
        provenance: i.snap.last_generation.clone(),
        can_rollback,
    })
}

pub(super) fn handoff_receipt_key(data: &HandoffReceiptData) -> (String, String, u64) {
    (
        data.source_key.clone(),
        data.agent_path.clone(),
        content_hash(data),
    )
}

pub(super) fn handoff_receipt(store: Store) -> View {
    view().child(each(
        move || {
            let has_live = store.focused_has_live();
            store
                .with_focused(|i| build_handoff_receipt(i, has_live))
                .flatten()
                .into_iter()
                .collect::<Vec<_>>()
        },
        handoff_receipt_key,
        move |item, _| {
            let HandoffReceiptData {
                source_key, agent_path, tape_hash, can_rollback, branch, proofs, has_changes,
                provenance, ..
            } = item.get();
            let expanded = signal(branch.is_some() || !proofs.is_empty());
            let details = when(move || expanded.get(), move || {
                let HandoffReceiptData {
                    activity, proofs, branch, cells, commands, ..
                } = item.get();
                let commands_open = signal(false);

                let phase = match activity {
                    Activity::Paused => crate::activity::AgentPhase::Waiting,
                    _ => crate::activity::AgentPhase::Done,
                };
                let status_led_color = match phase {
                    crate::activity::AgentPhase::Waiting => ink::wait(),
                    _ => ink::run(),
                };
                let status_label = phase.label();

                let summary = branch.as_ref().map_or("No confirmed delivery", |b| {
                    b.summary.as_deref().unwrap_or("Selected changes")
                });
                let mut receipt = card().mt(px(4.)).p(px(12.)).gap(px(6.)).child(
                    row().gap(px(6.))
                        .child(small(summary.to_owned()).min_w(px(0.)).flex_1().truncate())
                        .child(status_dot(6., move || status_led_color))
                        .child(caption(status_label)),
                );

                if !proofs.is_empty() {
                    let mut proof_row = row().gap(px(6.0));
                    for p in proofs {
                        let label = if branch.is_some() {
                            format!("✓ {p}")
                        } else {
                            format!("Local command · {p} · completed")
                        };
                        proof_row = proof_row.child(tag_toned(label, ink::run, ink::run_wash));
                    }
                    receipt = receipt.child(proof_row);
                }

                if let Some(b) = &branch {
                    let mut anchor_row = row()
                        .gap(px(8.0))
                        .child(caption(format!("Selected · {}", b.delivery.label())))
                        .child(mono_small(b.name.clone()).text_color(ink::text));
                    if let Some(base) = &b.base {
                        anchor_row = anchor_row.child(caption(format!("from {base}")));
                    }
                    if let Some(ws_ref) = &b.workspace_ref {
                        anchor_row = anchor_row.child(path(ws_ref.clone()));
                    }
                    if let Some(diff_sum) = &b.diff_summary {
                        anchor_row =
                            anchor_row.child(mono(diff_sum.clone()).text_color(ink::muted));
                    }
                    if let Some(bk) = b.backing_kind {
                        let (label, is_fb) = crate::changes_view::backing_display(Some(bk));
                        anchor_row = anchor_row.child(if is_fb {
                            tag_toned(label, ink::wait, ink::warn_wash)
                        } else {
                            tag(label)
                        });
                    }
                    receipt = receipt.child(anchor_row);
                }

                // Tabular Machine Telemetry Footer Strip
                if !cells.is_empty() || !commands.is_empty() {
                    let mut strip = row()
                        .gap(px(16.0))
                        .flex_wrap();
                    for (k, v) in cells {
                        strip = strip.child(
                            row()
                                .gap(px(4.0))
                                .child(caption(k))
                                .child(mono_small(v).text_color(ink::text)),
                        );
                    }
                    strip = strip.child(view().flex_1());
                    if !commands.is_empty() {
                        let cmd_count = commands.len();
                        strip = strip.child(button_sized(
                            move || {
                                if commands_open.get() {
                                    format!("Commands ({cmd_count}) ▾")
                                } else {
                                    format!("Commands ({cmd_count}) ▸")
                                }
                            },
                            Tone::Quiet,
                            BtnSize::Xs,
                            move || commands_open.update(|v| *v = !*v),
                        ));
                    }
                    receipt = receipt.child(hairline()).child(strip);
                }

                if !commands.is_empty() {
                    let cmd_list = commands;
                    receipt = receipt.child(when(
                        move || commands_open.get(),
                        move || {
                            let mut box_col = column()
                                .p(px(12.0))
                                .gap(px(4.0))
                                .rounded(px(R_SM))
                                .bg(ink::well);
                            for cmd in &cmd_list {
                                box_col = box_col.child(mono_small(format!("$ {cmd}")));
                            }
                            box_col
                        },
                    ));
                }

                receipt
            });

            let mut actions_row = row().flex_wrap().gap(px(6.))
                .child(disclosure("Turn details", move || expanded.get(), move || {
                    expanded.update(|v| *v = !*v);
                }));
            if let Some(prov) = &provenance {
                actions_row = actions_row.child(
                    caption(crate::settings::routing::provenance_route_label(prov)).truncate(),
                );
                if let Some(badge) = crate::model::fallback_badge_label(prov) {
                    actions_row = actions_row.child(tag_toned(badge, ink::wait, ink::warn_wash));
                }
            }
            actions_row = actions_row.child(view().flex_1());
            if has_changes {
                let boot = source_key.clone();
                actions_row = actions_row.child(button_sized(
                    "View project changes",Tone::Quiet,BtnSize::Xs,
                    move || store.open_tile(crate::desktop::Target::Diff(boot.clone()), false)
                ));
            }
            if can_rollback {
                let boot = source_key;
                let agent = agent_path;
                actions_row = actions_row.child(button_sized(
                    "Rewind context",
                    Tone::Quiet,
                    BtnSize::Xs,
                    move || {
                        let boot = boot.clone();
                        let agent = agent.clone();
                        store.request_confirm(
                            "Rewind last turn?",
                            "Rewinds in-memory conversation context by 1 turn; workspace files are not reverted.",
                            "Rewind -1 turn",
                            move || {
                                let target =
                                    store.confirm_tape(&boot, &agent, &format!("{tape_hash:016x}"));
                                if let Err(reason) = target
                                    .and_then(|_| store.rollback_instance_turns(&boot, &agent, 1))
                                {
                                    store.toast.set(Some((reason, false)));
                                }
                            },
                        );
                    },
                ));
            }
            let open_editor_btn = if let Some(ed) = store.desktop.reading_tile.is_none().then(||use_part::<ButtonParts>(ids::STAGE_OPEN_EDITOR)).flatten()
            {
                ed.bind_trigger(button_sized_view("Open ↗", Tone::Quiet, BtnSize::Xs))
            } else {
                button_sized("Open ↗", Tone::Quiet, BtnSize::Xs, move || {
                    store.open_in_editor()
                })
            };
            actions_row = actions_row.child(open_editor_btn);

            column().gap(px(2.)).child(details).child(actions_row)
        },
    ))
}
