use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BranchDiffSummary {
    pub boot_key: String,
    pub files: usize,
    pub added: usize,
    pub removed: usize,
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

fn plan_section(steps: Memo<Vec<PlanStep>>) -> View {
    let expanded = signal(true);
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

use crate::desktop::agents_monitor::{AgentEntry, MonitorFilter, project_agents};
use crate::desktop::hint;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Panel {
    Decision,
    Agents,
    Plan,
    More,
}

fn inline_attention_key(item: &(usize, usize, crate::state::Attention)) -> String {
    item.2.identity()
}

fn display_title(entry: &AgentEntry) -> &str {
    match entry.title.trim() {
        "" | "Root" | "root" | "Agent" | "Process" | "Subagent" => {
            if entry.path_badge == "root" {
                &entry.instance_label
            } else {
                &entry.path_badge
            }
        }
        title => title,
    }
}

fn local_agents(inst: &Instance) -> Vec<AgentEntry> {
    let focused = inst.agent_path();
    let root = inst.snap.root_agent.is_empty() || focused == inst.snap.root_agent;
    project_agents(std::slice::from_ref(inst))
        .into_iter()
        .filter(|entry| root || entry.agent_path == focused)
        .collect()
}

fn agents_panel(store: Store, agents: Memo<Vec<AgentEntry>>, open: Signal<Option<Panel>>) -> View {
    column().p(px(5.)).child(each(
        move || agents.get(),
        AgentEntry::row_key,
        move |item, _| {
            let e = item.get();
            let name = display_title(&e).to_owned();
            let status = e.state.label();
            let seed = e.agent_path.clone();
            row()
                .gap(px(8.))
                .px(px(9.))
                .py(px(7.))
                .rounded(px(R_SM))
                .hover(|s| s.bg(ink::hover()))
                .cursor_pointer()
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label(format!("Open {name} · {status}"))
                .tooltip(hint(format!("{} · {}", e.instance_label, e.agent_path)))
                .on_press(move || {
                    open.set(None);
                    store.reveal_process(&e.instance_key, &e.agent_path);
                })
                .child(avatar::agent_avatar(
                    seed,
                    move || status.to_ascii_lowercase(),
                    14.,
                ))
                .child(
                    small(name)
                        .text_color(ink::text)
                        .font_weight(FontWeight::MEDIUM)
                        .flex_1()
                        .min_w(px(0.))
                        .truncate(),
                )
                .child(caption(status))
                .child(symbol_sized(
                    include_str!("../../assets/iconmcp/arrow-up-right.path"),
                    12.,
                    ink::muted,
                ))
        },
    ))
}

fn trigger(
    store: Store,
    open: Signal<Option<Panel>>,
    panel: Panel,
    label: impl Fn() -> String + Copy + 'static,
) -> View {
    row()
        .h(px(27.))
        .px(px(6.))
        .gap(px(5.))
        .rounded(px(7.))
        .min_w(px(0.))
        .cursor_pointer()
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(label)
        .bg(move || {
            if open.get() == Some(panel) {
                ink::card()
            } else {
                ink::clear()
            }
        })
        .hover(|s| s.bg(ink::hover()))
        .tooltip(hint(label))
        .on_press(move || {
            if open.get_untracked() == Some(panel) {
                open.set(None);
                return;
            }
            if panel == Panel::Decision {
                let Some((_, _, att)) = store.current_inline_attention() else {
                    return;
                };
                store.select_yield(&att);
            }
            open.set(Some(panel));
        })
}

/// A single local strip. Only the selected panel is mounted, above the strip.
pub(super) fn render(store: Store) -> impl IntoElement {
    effect(move || store.refresh_memory_brief(store.active_memory_domain()));
    let steps = computed(move || {
        store
            .with_focused(|i| i.snap.plan.clone())
            .unwrap_or_default()
    });
    let diff = computed(move || store.with_focused(branch_diff_summary).flatten());
    let agents = computed(move || store.with_focused(local_agents).unwrap_or_default());
    let running = computed(move || {
        agents.with(|entries| {
            let mut names = entries
                .iter()
                .filter(|e| MonitorFilter::Running.matches(e))
                .map(display_title);
            names
                .next()
                .map(|name| (name.to_owned(), 1 + names.count()))
        })
    });
    let decision = computed(move || {
        store.current_inline_attention().map(|(_, n, a)| {
            let name = crate::decision::child_workstream_name(store, &a)
                .1
                .unwrap_or_else(|| "Needs you".into());
            (name, n, a.request.title)
        })
    });
    let has_decision = move || decision.with(Option::is_some);
    let has_agents = move || running.with(Option::is_some);
    let has_plan = move || !steps.with(Vec::is_empty);
    let has_diff = move || diff.with(Option::is_some);
    let delegation = move || crate::desktop::delegation::control_item(store).is_some();
    let queue = move || crate::submissions::has_shelf_queue(store);
    let brief = move || store.has_due_memory_brief(&store.active_memory_domain());
    let extra = computed(move || {
        if delegation() {
            Some("Control")
        } else if store.parked_count() > 0 {
            Some(if store.missed_steer_preview().is_some() {
                "Missed steer"
            } else {
                "Drafts"
            })
        } else if queue() {
            Some("Queue")
        } else if brief() {
            Some("Brief")
        } else {
            None
        }
    });
    let more = move || extra.get().is_some();
    let open = signal(None::<Panel>);
    if let Some(stack) = use_layer_stack() {
        stack.register_layer_with_getter(
            "composer.activity",
            move || open.get_untracked().is_some(),
            true,
            move |_| {
                let _ = open.try_set(None);
            },
        );
    }
    let target = computed(move || store.with_focused(|i| (i.key().to_owned(), i.agent_path())));
    effect(move || {
        target.get();
        open.set(None);
    });
    effect(move || {
        let visible = match open.get() {
            Some(Panel::Decision) => store.current_inline_attention().is_some_and(|(_, _, a)| {
                store
                    .yield_selection
                    .with(|id| id.as_ref() == Some(&a.identity()))
            }),
            Some(Panel::Agents) => has_agents(),
            Some(Panel::Plan) => has_plan(),
            Some(Panel::More) => more(),
            None => return,
        };
        if !visible || store.desktop.agents_monitor.get() {
            open.set(None);
        }
    });
    let anchor = element_ref();
    let compact = signal(false);
    when(
        move || has_decision() || has_agents() || has_plan() || has_diff() || more(),
        move || {
            // The inset sides meet the Composer on its 14 pt corner arcs.
            // Extend the paint behind both curves without moving the controls.
            const UNDERLAP: f32 = 6.;
            row()
                .mx(px(5.))
                .h(px(36. + UNDERLAP))
                .pb(px(UNDERLAP))
                .mb(px(-UNDERLAP))
                .px(px(6.))
                .gap(px(3.))
                .rounded_t(px(13.))
                .border_1()
                .border_b(px(0.))
                .border_color(ink::line)
                .bg(ink::sidebar)
                .element_ref(&anchor)
                .on_layout(move |b: &Bounds<Points>| {
                    let n = b.size.width.0 < 500.;
                    if compact.get_untracked() != n {
                        compact.set(n)
                    }
                })
                .child(when(has_decision, move || {
                    trigger(store, open, Panel::Decision, move || {
                        decision.with(|d| {
                            d.as_ref()
                                .map(|(name, n, q)| format!("{name} · {q} ({n} pending)"))
                                .unwrap_or_default()
                        })
                    })
                    .child(status_dot(6., ink::wait))
                    .child(
                        small(move || {
                            decision.with(|d| {
                                d.as_ref()
                                    .map(|(name, n, _)| {
                                        let name =
                                            preview(name, if compact.get() { 10 } else { 20 });
                                        if *n > 1 {
                                            format!("{name} · {n}")
                                        } else {
                                            name
                                        }
                                    })
                                    .unwrap_or_default()
                            })
                        })
                        .text_color(ink::text)
                        .font_weight(FontWeight::MEDIUM)
                        .truncate(),
                    )
                    .child(dropdown_chevron(true))
                }))
                .child(when(has_agents, move || {
                    trigger(store, open, Panel::Agents, move || {
                        running.with(|a| {
                            format!(
                                "Show local agents · {} running",
                                a.as_ref().map_or(0, |(_, n)| *n)
                            )
                        })
                    })
                    .child(symbol_sized(
                        include_str!("../../assets/iconmcp/activity.path"),
                        13.,
                        ink::accent,
                    ))
                    .child(
                        small(move || {
                            running.with(|a| {
                                let Some((title, count)) = a else {
                                    return String::new();
                                };
                                if compact.get() {
                                    return count.to_string();
                                }
                                let name = preview(title, 16);
                                if *count > 1 {
                                    format!("{name}  +{}", count - 1)
                                } else {
                                    name
                                }
                            })
                        })
                        .truncate(),
                    )
                }))
                .child(view().flex_1())
                .child(when(more, move || {
                    trigger(store, open, Panel::More, move || {
                        extra.get().unwrap_or_default().to_owned()
                    })
                    .child(symbol_sized(
                        include_str!("../../assets/iconmcp/layers.path"),
                        13.,
                        ink::muted,
                    ))
                    .child(when(
                        move || !compact.get(),
                        move || small(move || extra.get().unwrap_or_default()),
                    ))
                }))
                .child(when(has_plan, move || {
                    trigger(store, open, Panel::Plan, move || {
                        steps.with(|s| plan_summary(s).2.unwrap_or_else(|| "Plan complete".into()))
                    })
                    .child(symbol_sized(
                        include_str!("../../assets/iconmcp/clipboard.path"),
                        13.,
                        ink::muted,
                    ))
                    .child(
                        small(move || {
                            steps.with(|s| {
                                let (d, n, _) = plan_summary(s);
                                format!("{d}/{n}")
                            })
                        })
                        .tabular_nums(),
                    )
                }))
                .child(when(has_diff, move || {
                    row()
                        .h(px(27.))
                        .px(px(6.))
                        .gap(px(5.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .accessible(true)
                        .role(AccessibilityRole::Button)
                        .label("View changes")
                        .hover(|s| s.bg(ink::hover()))
                        .tooltip(hint(move || {
                            diff.with(|d| {
                                d.as_ref()
                                    .map(|d| {
                                        format!(
                                            "View changes · +{} −{}  {}",
                                            d.added,
                                            d.removed,
                                            crate::platform_chrome::PlatformChrome::current()
                                                .mod_key("D")
                                        )
                                    })
                                    .unwrap_or_default()
                            })
                        }))
                        .on_press(move || {
                            if let Some(d) = diff.get_untracked() {
                                store.open_tile(crate::desktop::Target::Diff(d.boot_key), false)
                            }
                        })
                        .child(symbol_sized(
                            include_str!("../../assets/iconmcp/file-code.path"),
                            13.,
                            ink::muted,
                        ))
                        .child(
                            small(move || {
                                diff.with(|d| {
                                    d.as_ref()
                                        .map(|d| {
                                            if compact.get() {
                                                d.files.to_string()
                                            } else {
                                                format!(
                                                    "{} {}",
                                                    d.files,
                                                    if d.files == 1 { "file" } else { "files" }
                                                )
                                            }
                                        })
                                        .unwrap_or_default()
                                })
                            })
                            .tabular_nums(),
                        )
                }))
                .child(each(
                    move || open.get().into_iter().collect::<Vec<_>>(),
                    |p: &Panel| *p,
                    move |item, _| {
                        let panel = item.get();
                        let content = match panel {
                            Panel::Decision => column().child(each(
                                move || {
                                    store
                                        .current_inline_attention()
                                        .into_iter()
                                        .collect::<Vec<_>>()
                                },
                                inline_attention_key,
                                move |item, _| {
                                    let (_, _, att) = item.get_untracked();
                                    crate::decision::render_inline(store, att, move || {
                                        let (idx, total, _) = item.get();
                                        Some((idx, total))
                                    })
                                },
                            )),
                            Panel::Agents => agents_panel(store, agents, open),
                            Panel::Plan => plan_section(steps),
                            Panel::More => column()
                                .py(px(5.))
                                .child(when(delegation, move || {
                                    crate::desktop::delegation::control_row(store)
                                }))
                                .child(when(queue, move || {
                                    crate::submissions::queue_shelf_section(store)
                                }))
                                .child(parked_drafts_row(store))
                                .child(when(brief, move || morning_brief_capsule(store))),
                        };
                        nsh_core::element::overlay()
                            .anchor(&anchor)
                            .placement(nsh_core::overlay::Placement::Top)
                            .align(if matches!(panel, Panel::Decision | Panel::Agents) {
                                nsh_core::overlay::Align::Start
                            } else {
                                nsh_core::overlay::Align::End
                            })
                            .offset(px(6.))
                            .margin(px(8.))
                            .on_press_outside(move |_: &Point<Points>| open.set(None))
                            .on_cancel(move || open.set(None))
                            .child(
                                card()
                                    .w(move || {
                                        px((store.window_width.get() - 32.).clamp(
                                            280.,
                                            if panel == Panel::Decision { 436. } else { 350. },
                                        ))
                                    })
                                    .rounded(px(13.))
                                    .shadow(floating())
                                    .child(scroll().max_h(px(290.)).child(content)),
                            )
                    },
                ))
        },
    )
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_agent_shelf_keeps_one_row_and_collapses_when_idle() {
        use crate::{
            agent_bridge::tests::mock_live_instance,
            client::Peer,
            model::{PendingRequest, ProcessNode},
        };
        let (mut harness, (store, anchor)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            let anchor = element_ref();
            let content = column()
                .w(px(410.))
                .element_ref(&anchor)
                .child(render(store));
            (
                column().child(content).child(view().flex_1()),
                (store, anchor),
            )
        });
        let node = harness.with_agent(move |_| anchor.node().unwrap());
        let height =
            |h: &nsh_ui_sdk::AgentCoreHarness| h.core().measure(node).unwrap().frame.size.height.0;
        assert_eq!(height(&harness), 0.);
        for count in [3, 8] {
            harness.with_agent(move |_| {
                let mut inst = mock_live_instance("local", "/agent/1", "/agent/1");
                inst.snap.observed = Some(std::time::Instant::now());
                inst.snap.peers_observed = inst.snap.observed;
                inst.snap.requests = vec![PendingRequest::from_files(
                    "r1",
                    "question",
                    "Which units?",
                    "{}",
                )];
                inst.snap.plan = vec![PlanStep {
                    status: "in_progress".into(),
                    content: "Check axes".into(),
                }];
                for pid in 2..=count {
                    let path = format!("/agent/{pid}");
                    inst.snap.processes.push(ProcessNode {
                        pid,
                        parent_pid: Some(1),
                        agent_path: path.clone(),
                        title: format!("Reviewer {pid}"),
                        status: "running".into(),
                    });
                    inst.snap.peers.push(Peer {
                        path,
                        activity: Activity::Running,
                        requests: vec![],
                        requests_complete: true,
                        messages: vec![],
                        queue: Default::default(),
                        delegation: None,
                    });
                }
                let roster = local_agents(&inst);
                assert_eq!(roster.len(), count as usize);
                assert_eq!(
                    roster
                        .iter()
                        .filter(|e| MonitorFilter::Running.matches(e))
                        .count(),
                    (count - 1) as usize
                );
                let mut child = inst.clone();
                child.agent = Some("/agent/2".into());
                assert!(
                    local_agents(&child)
                        .iter()
                        .all(|entry| entry.agent_path == "/agent/2")
                );
                store.instances.set(vec![inst]);
                store.focus.set(Some("local".into()));
            });
            harness.flush_tasks();
            assert_eq!(height(&harness), 36.);
        }
        harness.with_agent(move |_| store.instances.set(Vec::new()));
        harness.flush_tasks();
        assert_eq!(height(&harness), 0.);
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

    #[test]
    fn inline_attention_key_stays_stable_when_pager_total_changes() {
        let req = crate::model::PendingRequest::from_files("r1", "confirmation", "Approve?", "{}");
        let att = crate::state::Attention {
            key: "b1".into(),
            agent: "/agent/8".into(),
            instance_label: "alan".into(),
            source: "/agent/8/requests/r1".into(),
            request: req,
        };
        assert_eq!(
            inline_attention_key(&(0, 2, att.clone())),
            inline_attention_key(&(0, 3, att.clone()))
        );
        assert_eq!(
            inline_attention_key(&(0, 2, att.clone())),
            inline_attention_key(&(1, 3, att.clone()))
        );

        let mounts = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let mounts_for_mount = std::rc::Rc::clone(&mounts);
        let (mut harness, pager_sig) = nsh_ui_sdk::AgentCoreHarness::mount_with(move || {
            let store = Store::new();
            let pager_sig = signal((0usize, 2usize, att));
            let v = column().child(each(
                move || vec![pager_sig.get()],
                inline_attention_key,
                move |item, _| {
                    mounts_for_mount.set(mounts_for_mount.get() + 1);
                    let (_, _, a) = item.get_untracked();
                    crate::decision::render_inline(store, a, move || {
                        let (idx, total, _) = item.get();
                        Some((idx, total))
                    })
                },
            ));
            (v, pager_sig)
        });
        let initial_mounts = mounts.get();
        assert_eq!(initial_mounts, 1, "initial decision should mount once");
        harness.with_agent(move |_| {
            pager_sig.update(|entry| entry.1 = 3);
        });
        harness.flush_tasks();
        assert_eq!(
            mounts.get(),
            initial_mounts,
            "adding another child yield must update pager reactively without remounting the inline decision"
        );
        // Switching to a genuinely different decision identity remounts for the new decision.
        let other_req =
            crate::model::PendingRequest::from_files("r2", "confirmation", "Other?", "{}");
        let other_att = crate::state::Attention {
            key: "b1".into(),
            agent: "/agent/12".into(),
            instance_label: "alan".into(),
            source: "/agent/12/requests/r2".into(),
            request: other_req,
        };
        harness.with_agent(move |_| {
            pager_sig.set((1, 3, other_att));
        });
        harness.flush_tasks();
        assert_eq!(mounts.get(), initial_mounts + 1);
    }
}
