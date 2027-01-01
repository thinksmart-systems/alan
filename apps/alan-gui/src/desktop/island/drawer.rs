//! Agent list and single-request review.

use super::{host_label_for_instance, order::personal::builtins, yield_strip::render_yield_triage};
use crate::{
    components::*,
    desktop::{
        agents_monitor::{
            AgentEntry, AgentSource, AgentState, MonitorFilter, MonitorSummary, apply_delegation,
            filter_agents,
        },
        hint,
    },
    state::{Store, preview},
};
use nsh_core::prelude::*;

mod project;
mod streams;

type ColorFn = fn() -> Hsla;

const CORE_FILTERS: [MonitorFilter; 4] = [
    MonitorFilter::All,
    MonitorFilter::NeedsYou,
    MonitorFilter::Running,
    MonitorFilter::External,
];

fn filter_tab_label(filter: MonitorFilter, count: usize) -> String {
    let name = match filter {
        MonitorFilter::All => "All",
        MonitorFilter::NeedsYou => "Needs you",
        MonitorFilter::External => "External",
        MonitorFilter::Running => "Running",
    };
    if count > 0 {
        format!("{name} {count}")
    } else {
        name.to_string()
    }
}

fn status_dot_color(state: AgentState) -> ColorFn {
    match state {
        AgentState::NeedsYou => ink::wait,
        AgentState::Running => ink::run,
        AgentState::Held | AgentState::Paused => ink::accent,
        AgentState::ExternalActive | AgentState::Idle | AgentState::Unknown => ink::muted,
    }
}

/// Concise second-line activity copy that omits `"No recent activity"` boilerplate.
#[cfg(test)]
fn format_agent_activity_line(entry: &AgentEntry) -> String {
    activity_line(entry, None)
}
fn activity_line(entry: &AgentEntry, label: Option<&str>) -> String {
    if entry.state == AgentState::Unknown {
        return entry.state.label().into();
    }
    let trimmed = entry.preview.trim();
    let trimmed = trimmed.strip_prefix("Needs you: ").unwrap_or(trimmed);
    let has_real_preview = !trimmed.is_empty()
        && trimmed != "No recent activity"
        && trimmed != preview(&entry.title, 84)
        && trimmed != entry.display_title();

    let mut line = if has_real_preview {
        trimmed.to_string()
    } else if let Some(custom) = label {
        custom.to_owned()
    } else if entry.source == AgentSource::Managed || entry.state == AgentState::ExternalActive {
        entry.state.label().to_string()
    } else {
        format!("{} · {}", entry.state.label(), entry.source.label())
    };

    if entry.pending_requests > 1 {
        line = format!("{} requests · {line}", entry.pending_requests);
    } else if entry.paused_queue_count > 0 {
        line.push_str(&format!(" · {} queued", entry.paused_queue_count));
    } else if entry.queue_paused && !matches!(entry.state, AgentState::Paused) {
        line.push_str(" · paused");
    }
    line
}

fn review_entry(
    store: Store,
    key: &str,
    agent: &str,
    request: Option<&crate::model::PendingRequest>,
) {
    let found = store
        .attention()
        .into_iter()
        .find(|att| att.key == key && att.agent == agent && request == Some(&att.request));
    if let Some(att) = found {
        store.desktop.monitor_detail.set(None);
        store.review_from_monitor(&att);
    }
}

fn filter_pill(tab: MonitorFilter, summary: Memo<MonitorSummary>, store: Store) -> View {
    let active_filter = store.desktop.monitor_filter;
    row()
        .h(px(26.))
        .px(px(4.))
        .rounded(px(R_SM))
        .cursor_pointer()
        .bg(move || {
            if active_filter.get() == tab {
                ink::select()
            } else {
                ink::clear()
            }
        })
        .hover(move |s| {
            s.bg(move || {
                if active_filter.get() == tab {
                    ink::select()
                } else {
                    ink::hover()
                }
            })
        })
        .focus_visible(|s| s.ring(px(2.)).ring_color(ink::accent))
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(move || filter_tab_label(tab, summary.get().count_for(tab)))
        .test_id(&format!("alan.monitor.filter.{tab:?}"))
        .on_press(move || {
            store.yield_inspect_open.set(false);
            store.desktop.monitor_detail.set(None);
            store.desktop.monitor_order.set(None);
            active_filter.set(tab);
        })
        .child(
            styled(tab.label(), ts::CAPTION, 15., move || {
                if active_filter.get() == tab {
                    ink::text()
                } else {
                    ink::muted()
                }
            })
            .font_weight(FontWeight::MEDIUM)
            .tabular_nums(),
        )
}

fn agent_detail(store: Store, entry: AgentEntry, label: Option<String>) -> impl IntoElement {
    let primary_action: Option<View> = if entry.state == AgentState::NeedsYou {
        let key = entry.instance_key.clone();
        let agent = entry.agent_path.clone();
        let request = entry.first_request.clone();
        Some(button_sized(
            "Review",
            Tone::Primary,
            BtnSize::Xs,
            move || {
                review_entry(store, &key, &agent, request.as_deref());
            },
        ))
    } else {
        None
    };
    let host = super::machine_label(store, &entry.instance_key);
    let mut location = format!(
        "{host} · {} · {}",
        entry.source.label(),
        entry.instance_label
    );
    if !location.ends_with(&entry.short_id) {
        location.push_str(&format!(" · {}", entry.short_id));
    }
    let mut body = column()
        .p(px(12.))
        .gap(px(8.))
        .child(section(entry.state.label()).text_color(status_dot_color(entry.state)))
        .child(title(entry.display_title().to_owned()))
        .child(small(location))
        .child(path(entry.agent_path.clone()));
    // Keep the click targets in place as the live catalog or preview refreshes.
    let visit = |label, id, path: String| {
        let key = entry.instance_key.clone();
        button_sized(label, Tone::Plain, BtnSize::Xs, move || {
            store.visit_monitored_agent(&key, &path)
        })
        .test_id(id)
    };
    let mut nav = row().gap(px(6.)).flex_wrap().child(visit(
        "Go to Agent ↗",
        "alan.monitor.visit",
        entry.agent_path.clone(),
    ));
    if let Some((path, _)) = &entry.parent {
        nav = nav.child(visit("Go to parent ↗", "alan.monitor.parent", path.clone()));
    }
    let resource_boot = entry.instance_key.clone();
    let resource_path = entry.agent_path.clone();
    nav = nav.child(button_sized(
        "Resources ↗",
        Tone::Plain,
        BtnSize::Xs,
        move || store.agent_resources(&resource_boot, &resource_path),
    ));
    let key = entry.instance_key.clone();
    let path = entry.agent_path.clone();
    nav = nav.child(
        button_sized("View Tape ↗", Tone::Plain, BtnSize::Xs, move || {
            store.inspect_tape(&key, &path)
        })
        .test_id("alan.monitor.tape"),
    );
    body = body.child(nav);
    if let Some((parent, name)) = &entry.parent {
        body = body.child(small(format!("Subagent of {name} · {parent}")));
    }
    if entry.path_badge == "root" {
        body = body.child(small("Root Agent"));
    }
    if let Some((kind, project, stream)) = &entry.stream {
        let project = project.clone();
        let kind = *kind;
        body = body.child(small(move || {
            let label = store
                .projects
                .with(|ps| {
                    ps.iter()
                        .find(|p| p.project_key == project)
                        .map(|p| p.display_name())
                })
                .unwrap_or_else(|| preview(&project, 16));
            format!("{kind} · {label}")
        }));
        if stream != entry.display_title() && !stream.starts_with("agent-") {
            body = body.child(small(stream.clone()));
        }
    }
    body = body
        .child(divider_h())
        .child(crate::components::body(activity_line(
            &entry,
            label.as_deref(),
        )));
    if let Some(action) = primary_action {
        body = body.child(row().child(action));
    }
    if entry.state != AgentState::Unknown
        && let Some((verb, rev)) = entry.delegation
        && let Some((label, hint)) = match verb {
            "grant" => Some(("Allow writes", "Allow this client to operate this Agent.")),
            "takeover" => Some((
                "Revoke writes",
                "Pause the queue and block client writes. The current turn can finish.",
            )),
            "handback" => Some((
                "Allow writes again",
                "Restore access for this client without resuming queued work.",
            )),
            _ => None,
        }
    {
        body = body
            .child(divider_h())
            .child(section("External client access"))
            .child(small(hint))
            .child(
                row().child(button_sized(label, Tone::Plain, BtnSize::Xs, move || {
                    apply_delegation(store, &entry.instance_key, &entry.agent_path, verb, rev);
                })),
            );
    }
    scroll().flex_1().min_h(px(0.)).child(body)
}

fn render_agent_row(
    store: Store,
    entry: AgentEntry,
    host_label: Option<String>,
    multiple: bool,
    label: Option<String>,
    team: Option<streams::Team>,
    expanded: Signal<Option<(String, String)>>,
) -> View {
    let name = team
        .as_ref()
        .map_or_else(|| entry.display_title().to_owned(), |t| t.title.clone());
    let inset = if team.is_none() && entry.parent.is_some() {
        16.
    } else {
        8.
    };
    let relation = if team.is_some() {
        "Workstream".into()
    } else {
        entry.relationship()
    };
    let dot_color = status_dot_color(entry.state);
    let activity_line = activity_line(&entry, label.as_deref());
    let key = (entry.instance_key, entry.agent_path);
    let selection = key.clone();
    let current = computed(move || {
        store
            .with_focused(|i| i.key() == selection.0 && i.agent_path() == selection.1)
            .unwrap_or(false)
    });
    let selection = key.clone();
    let selected = move || {
        store
            .desktop
            .monitor_detail
            .with(|detail| detail.as_ref() == Some(&selection))
    };
    let row_a11y_label = format!(
        "Inspect {name} · {relation} · {} · {} · {} · {}",
        entry.instance_label,
        entry.path_badge,
        entry.state.label(),
        activity_line
    );
    let context = if name == entry.instance_label {
        entry.path_badge
    } else {
        entry.instance_label
    };
    let context = if let Some(host) = host_label {
        format!("{host} · {context}")
    } else {
        context
    };
    let mut line_one = row().gap(px(6.)).min_w(px(0.)).child(
        small(name)
            .text_color(ink::text)
            .font_weight(FontWeight::MEDIUM)
            .flex_1()
            .min_w(px(0.))
            .truncate(),
    );
    // Keep a single qualifier on the title line. Preserve the leading words
    // of the actual request even when the parent has a long name.
    let brief = matches!(
        entry.state,
        AgentState::Idle | AgentState::ExternalActive | AgentState::Unknown
    ) || activity_line == entry.state.label();
    if multiple {
        line_one = line_one.child(caption(context).max_w(px(68.)).truncate());
    } else if !relation.is_empty() {
        line_one = line_one.child(caption(relation.clone()).max_w(px(80.)).truncate());
    }
    let mut copy = column().gap(px(0.)).flex_1().min_w(px(0.)).child(line_one);
    if !brief {
        let mut detail = row().gap(px(4.)).min_w(px(0.)).child(
            caption(activity_line)
                .text_color(ink::muted)
                .flex_1()
                .min_w(px(0.))
                .truncate(),
        );
        if multiple && entry.parent.is_some() {
            detail = detail.child(caption(relation).max_w(px(68.)).truncate());
        }
        copy = copy.child(detail);
    }
    let clickable_body = row()
        .w_full()
        .min_w(px(0.))
        .pl(px(inset))
        .pr(px(8.))
        .h(px(if brief { 28. } else { 40. }))
        .gap(px(7.))
        .rounded(px(R_SM))
        .bg(move || {
            if current.get() {
                ink::accent_wash()
            } else if selected() {
                ink::select()
            } else {
                ink::clear()
            }
        })
        .hover(|s| s.bg(ink::hover()))
        .focus_visible(|s| s.ring(px(2.)).ring_color(ink::accent))
        .cursor_pointer()
        .accessible(true)
        .role(AccessibilityRole::Button)
        .test_id(&format!("alan.monitor.row.{}.{}", key.0, key.1))
        .label(row_a11y_label.clone())
        .tooltip(hint(row_a11y_label))
        .on_press(move || {
            store.desktop.monitor_order.set(None);
            if entry.state == AgentState::NeedsYou
                && store.desktop.monitor_filter.get_untracked() != MonitorFilter::External
            {
                review_entry(store, &key.0, &key.1, entry.first_request.as_deref());
            } else {
                store.yield_inspect_open.set(false);
                store.desktop.monitor_detail.set(Some(key.clone()));
            }
        })
        .child(status_dot(6., dot_color))
        .child(copy)
        .child(symbol_sized(
            include_str!("../../../assets/iconmcp/chevron-right.path"),
            11.,
            move || {
                if current.get() {
                    ink::accent()
                } else {
                    ink::faint()
                }
            },
        ));
    if let Some(team) = team {
        column()
            .gap(px(0.))
            .child(
                row()
                    .gap(px(0.))
                    .child(clickable_body.min_w(px(0.)).flex_1())
                    .child(team.disclosure(store, expanded)),
            )
            .child(team.detail(store, expanded))
    } else {
        clickable_body
    }
}

pub(crate) fn monitor_content(store: Store, id: u64) -> View {
    let active_filter = store.desktop.monitor_filter;
    let detail = store.desktop.monitor_detail;
    let all_entries = computed(move || super::order::entries(store));
    let answers = builtins::observe(store, all_entries);
    let label = move |e: &AgentEntry| {
        answers.with(|a| {
            a.get(builtins::ACTIVITY, e)
                .and_then(|x| x.as_str())
                .map(str::to_owned)
        })
    };
    let select = move |list: &[AgentEntry], filter| {
        let site = match filter {
            MonitorFilter::Running => builtins::RUNNING,
            MonitorFilter::External => builtins::EXTERNAL,
            _ => return filter_agents(list, filter),
        };
        answers.with(|a| {
            list.iter()
                .filter(|e| {
                    a.get(site, e)
                        .and_then(|v| v.as_bool())
                        .unwrap_or_else(|| filter.matches(e))
                })
                .cloned()
                .collect()
        })
    };
    let summary = computed(move || {
        all_entries.with(|list| {
            let mut counts = MonitorSummary::from_entries(list);
            counts.running = select(list, MonitorFilter::Running).len();
            counts.external = select(list, MonitorFilter::External).len();
            counts
        })
    });

    let expanded = signal(None);
    let visible = computed(move || {
        let entries = all_entries.with(|list| select(list, active_filter.get()));
        let multiple = entries.first().is_some_and(|first| {
            entries.iter().any(|e| {
                e.instance_key != first.instance_key || e.instance_label != first.instance_label
            })
        });
        let entries = if active_filter.get() == MonitorFilter::All {
            streams::project(store, &entries)
        } else {
            entries.into_iter().map(|e| (e, None)).collect()
        };
        let mut rows = Vec::with_capacity(entries.len());
        for group in entries.chunk_by(|a, b| a.0.state == b.0.state) {
            for (idx, (entry, team)) in group.iter().enumerate() {
                let host_label = host_label_for_instance(store, &entry.instance_key);
                rows.push((
                    entry.clone(),
                    host_label,
                    if idx == 0 { group.len() } else { 0 },
                    multiple,
                    label(entry),
                    team.clone(),
                ));
            }
        }
        rows
    });
    let mut header = row().h(px(34.)).px(px(4.)).gap(px(2.)).items_center();
    for tab in CORE_FILTERS {
        header = header.child(filter_pill(tab, summary, store));
    }
    header = header.child(view().flex_1()).child(
        row()
            .w(px(24.))
            .h(px(24.))
            .justify_center()
            .rounded(px(R_SM))
            .cursor_pointer()
            .hover(|s| s.bg(ink::hover()))
            .accessible(true)
            .role(AccessibilityRole::Button)
            .label("Scan hosts")
            .tooltip(hint("Scan hosts"))
            .on_press(move || store.scan())
            .child(symbol_sized(
                include_str!("../../../assets/iconmcp/refresh.path"),
                13.,
                ink::muted,
            )),
    );
    let empty_all = move || {
        column()
            .items_center()
            .justify_center()
            .p(px(10.))
            .gap(px(8.))
            .child(body("No live Agents").font_weight(FontWeight::MEDIUM))
            .child(
                caption("Local, VM, remote, and external Alan Agents appear here automatically.")
                    .text_color(ink::muted),
            )
            .child(row().pt(px(4.)).gap(px(8.)).child(button_sized(
                "Open Project",
                Tone::Primary,
                BtnSize::Xs,
                move || {
                    store.pick_project();
                },
            )))
    };

    let empty_filtered = move || {
        column()
            .items_center()
            .justify_center()
            .p(px(20.))
            .gap(px(8.))
            .child(small(move || {
                format!("No Agents in \"{}\"", active_filter.get().label())
            }))
            .child(button_sized(
                "Show All",
                Tone::Plain,
                BtnSize::Xs,
                move || active_filter.set(MonitorFilter::All),
            ))
    };

    let inspecting = move || store.yield_inspect_open.get() && store.current_yield().is_some();
    let selected = computed(move || {
        detail.with(|target| {
            let (key, path) = target.as_ref()?;
            all_entries.with(|list| {
                list.iter()
                    .find(|e| e.instance_key == *key && e.agent_path == *path)
                    .cloned()
            })
        })
    });
    let show_detail = computed(move || inspecting() || selected.with(Option::is_some));
    let split = computed(move || show_detail.get() && store.scoped_width(id) >= 500.);
    let list_y = stored(0f32);
    let list_body = move || {
        let list = element_ref();
        let initial = stored(list_y.get());
        scroll()
            .test_id("alan.monitor.list")
            .element_ref(&list)
            .on_scroll(move |e: &nsh_core::element::ScrollEvent| {
                list_y.replace(e.offset.y.0);
            })
            .on_layout(move |_: &Bounds<Points>| {
                let offset = initial.get();
                if offset > 0. {
                    initial.replace(0.);
                    list.scroll_to(point(px(0.), px(offset)), false);
                }
            })
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .child(
                column()
                    .gap(px(0.))
                    .p(px(4.))
                    .child(project::panel(store, all_entries))
                    .child(when(move || all_entries.with(Vec::is_empty), empty_all))
                    .child(when(
                        move || !all_entries.with(Vec::is_empty) && visible.with(Vec::is_empty),
                        empty_filtered,
                    ))
                    .child(each(
                        move || visible.get(),
                        |(entry, host_label, count, multiple, label, team)| {
                            format!(
                                "{}:{host_label:?}:{count}:{multiple}:{label:?}:{:?}",
                                entry.row_key(),
                                team.as_ref().map(streams::Team::key)
                            )
                        },
                        move |item, _| {
                            let (entry, host_label, count, multiple, label, team) = item.get();
                            let state = entry.state;
                            let content = render_agent_row(
                                store, entry, host_label, multiple, label, team, expanded,
                            );
                            if count == 0 {
                                return content;
                            }
                            column()
                                .gap(px(0.))
                                .child(
                                    row().h(px(22.)).px(px(8.)).child(
                                        section(format!("{}  {count}", state.label()))
                                            .text_color(status_dot_color(state)),
                                    ),
                                )
                                .child(content)
                        },
                    )),
            )
    };
    let details = move || {
        column()
            .test_id("alan.monitor.detail")
            .gap(px(0.))
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_hidden()
            .child(
                when(inspecting, move || render_yield_triage(store)).otherwise(move || {
                    column()
                        .gap(px(0.))
                        .flex_1()
                        .min_h(px(0.))
                        .child(
                            row().h(px(35.)).px(px(6.)).child(
                                button_sized("Back", Tone::Quiet, BtnSize::Xs, move || {
                                    detail.set(None)
                                })
                                .test_id("alan.monitor.back"),
                            ),
                        )
                        .child(divider_h())
                        .child(each(
                            move || {
                                selected
                                    .get()
                                    .map(|e| (label(&e), e))
                                    .into_iter()
                                    .collect::<Vec<_>>()
                            },
                            |(label, e)| format!("{}:{label:?}", e.row_key()),
                            move |item, _| {
                                let (label, entry) = item.get();
                                agent_detail(store, entry, label)
                            },
                        ))
                }),
            )
    };
    column()
        .flex_1()
        .min_h(px(0.))
        .gap(px(0.))
        .child(header)
        .child(divider_h())
        .child(super::order::binding(store, all_entries))
        .child(super::order::panel(store, all_entries))
        .child(
            row()
                .items_stretch()
                .gap(px(0.))
                .flex_1()
                .min_h(px(0.))
                .child(when(move || !show_detail.get() || split.get(), list_body))
                .child(when(move || split.get(), divider_v))
                .child(when(move || show_detail.get(), details)),
        )
}

#[cfg(test)]
mod tests {
    use super::{filter_tab_label, format_agent_activity_line};
    use crate::desktop::agents_monitor::{AgentEntry, AgentSource, AgentState, MonitorFilter};

    #[test]
    fn monitor_shows_live_work_on_the_machine_and_cross_machine_decisions_once() {
        use crate::{
            desktop::{
                scope::{HostScope, MachineScope},
                tests::live_root_instance,
            },
            model::PendingRequest,
            state::Store,
        };
        let (mut h, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (super::view(), Store::new()));
        h.with_agent(move |_| {
            let local = live_root_instance("mac", "Alan");
            let mut remote = live_root_instance("remote", "Remote");
            let mut finished = live_root_instance("old", "Done");
            finished.snap.processes[0].status = "exited".into();
            remote.snap.grants.push("/mnt/term/docs · read_only".into());
            store.remote.update(|r| {
                r.apply_attach_ready(
                    "peer",
                    "Mini",
                    "remote".into(),
                    "lease".into(),
                    1,
                    "direct".into(),
                )
            });
            store.instances.set(vec![local, remote, finished]);
            store
                .desktop
                .scope
                .set(MachineScope::Host(HostScope::LocalNative));
            let rows = super::super::order::entries(store);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].instance_key, "mac");
            store.instances.update(|list| {
                list[1].snap.requests.push(PendingRequest::from_files(
                    "other-id",
                    "confirmation",
                    "Confirm?",
                    "",
                ))
            });
            let rows = super::super::order::entries(store);
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].instance_key, "remote");
            assert_eq!(
                rows[0].first_request.as_ref().map(|r| r.id.as_str()),
                Some("other-id")
            );
            store.desktop.scope.set(MachineScope::All);
            assert_eq!(super::super::order::entries(store).len(), 2);
        });
    }

    fn sample_entry(source: AgentSource, state: AgentState, preview: &str) -> AgentEntry {
        AgentEntry {
            personal: false,
            effects: None,
            stream: None,
            parent: None,
            instance_key: "boot-1".into(),
            instance_label: "alan".into(),
            short_id: "boot-1".into(),
            agent_path: "/agent/1".into(),
            path_badge: "root".into(),
            title: "Root".into(),
            named: false,
            source,
            state,
            evidence: Default::default(),
            delegation: None,
            pending_requests: 0,
            first_request: None,
            paused_queue_count: 0,
            queue_paused: false,
            preview: preview.into(),
        }
    }

    #[test]
    fn first_line_of_evidence_is_actionable_and_never_stale() {
        let mut entry = sample_entry(
            AgentSource::Terminal,
            AgentState::NeedsYou,
            "Needs you: Read reports",
        );
        entry.pending_requests = 2;
        assert_eq!(
            format_agent_activity_line(&entry),
            "2 requests · Read reports"
        );
        entry.state = AgentState::Unknown;
        assert_eq!(format_agent_activity_line(&entry), "Unknown");
    }

    #[test]
    fn activity_line_omits_no_recent_activity_boilerplate_and_formats_concisely() {
        let idle_term = sample_entry(
            AgentSource::Terminal,
            AgentState::Idle,
            "No recent activity",
        );
        assert_eq!(format_agent_activity_line(&idle_term), "Idle · Terminal");

        let idle_managed =
            sample_entry(AgentSource::Managed, AgentState::Idle, "No recent activity");
        assert_eq!(format_agent_activity_line(&idle_managed), "Idle");

        let mut active = sample_entry(AgentSource::Managed, AgentState::Running, "Running tests");
        active.paused_queue_count = 2;
        assert_eq!(
            format_agent_activity_line(&active),
            "Running tests · 2 queued"
        );

        let mut no_update = sample_entry(AgentSource::Managed, AgentState::Running, "Layout");
        no_update.title = "Layout".into();
        assert_eq!(format_agent_activity_line(&no_update), "Running");
        let ext = sample_entry(
            AgentSource::External,
            AgentState::ExternalActive,
            "No recent activity",
        );
        assert_eq!(format_agent_activity_line(&ext), "Client connected");

        assert_eq!(filter_tab_label(MonitorFilter::All, 0), "All");
        assert_eq!(filter_tab_label(MonitorFilter::NeedsYou, 2), "Needs you 2");
        assert_eq!(filter_tab_label(MonitorFilter::Running, 3), "Running 3");
    }
}
