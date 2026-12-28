//! Agent list and single-request review.

use super::{host_label_for_instance, yield_strip::render_yield_triage};
use crate::{
    components::*,
    desktop::{
        agents_monitor::{
            AgentEntry, AgentSource, AgentState, MonitorFilter, MonitorSummary, apply_delegation,
            filter_agents, project_agents,
        },
        hint,
    },
    state::{Store, preview},
};
use nsh_core::prelude::*;

type ColorFn = fn() -> Hsla;

const CORE_FILTERS: [MonitorFilter; 3] = [
    MonitorFilter::All,
    MonitorFilter::NeedsYou,
    MonitorFilter::Running,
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
        AgentState::NeedsYou | AgentState::WaitingPermission => ink::wait,
        AgentState::Running => ink::run,
        AgentState::Held | AgentState::Paused => ink::accent,
        AgentState::ExternalActive | AgentState::Idle | AgentState::Unknown => ink::muted,
    }
}

/// Concise second-line activity copy that omits `"No recent activity"` boilerplate.
fn format_agent_activity_line(entry: &AgentEntry) -> String {
    let trimmed = entry.preview.trim();
    let trimmed = trimmed.strip_prefix("Needs you: ").unwrap_or(trimmed);
    let has_real_preview = !trimmed.is_empty()
        && trimmed != "No recent activity"
        && trimmed != preview(&entry.title, 84)
        && trimmed != entry.display_title();

    let mut line = if has_real_preview {
        trimmed.to_string()
    } else if entry.source == AgentSource::Managed || entry.state == AgentState::ExternalActive {
        entry.state.label().to_string()
    } else {
        format!("{} · {}", entry.state.label(), entry.source.label())
    };

    if entry.paused_queue_count > 0 {
        line.push_str(&format!(" · {} queued", entry.paused_queue_count));
    } else if entry.queue_paused && !matches!(entry.state, AgentState::Paused) {
        line.push_str(" · paused");
    }
    line
}

fn review_entry(store: Store, key: &str, agent: &str, request_id: Option<&str>) {
    let found = store.attention().into_iter().find(|att| {
        att.key == key && att.agent == agent && request_id.is_none_or(|id| att.request.id == id)
    });
    if let Some(att) = found {
        store.review_yield(&att);
    }
}

fn filter_pill(
    tab: MonitorFilter,
    summary: Memo<MonitorSummary>,
    active_filter: Signal<MonitorFilter>,
) -> View {
    row()
        .h(px(26.))
        .px(px(6.))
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
        .on_press(move || active_filter.set(tab))
        .child(
            styled(
                move || filter_tab_label(tab, summary.get().count_for(tab)),
                ts::CAPTION,
                15.,
                move || {
                    if active_filter.get() == tab {
                        ink::text()
                    } else {
                        ink::muted()
                    }
                },
            )
            .font_weight(FontWeight::MEDIUM)
            .tabular_nums(),
        )
}

fn render_agent_row(
    store: Store,
    entry: AgentEntry,
    host_label: Option<String>,
    first: bool,
) -> View {
    let name = entry.display_title().to_owned();
    let dot_color = status_dot_color(entry.state);
    let activity_line = format_agent_activity_line(&entry);
    let has_pending = entry.pending_requests > 0;

    // Single primary contextual action when actionable; clicking the row opens the Agent.
    let primary_action: Option<View> = if has_pending {
        let rk = entry.instance_key.clone();
        let rp = entry.agent_path.clone();
        let rr = entry.first_request_id;
        Some(button_sized(
            "Review",
            Tone::Quiet,
            BtnSize::Xs,
            move || {
                review_entry(store, &rk, &rp, rr.as_deref());
            },
        ))
    } else if let Some((verb, rev)) = entry.delegation
        && let Some((btn_label, tone)) = match verb {
            "grant" => Some(("Allow", Tone::Primary)),
            "takeover" => Some(("Take Over", Tone::Plain)),
            "handback" => Some(("Hand Back", Tone::Plain)),
            _ => None,
        }
    {
        let dk = entry.instance_key.clone();
        let dp = entry.agent_path.clone();
        Some(button_sized(btn_label, tone, BtnSize::Xs, move || {
            apply_delegation(store, &dk, &dp, verb, rev);
        }))
    } else {
        None
    };

    let open_key = entry.instance_key;
    let open_path = entry.agent_path;
    let row_a11y_label = format!("Open {} {}", entry.instance_label, entry.path_badge);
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
    let line_one = row()
        .gap(px(6.))
        .min_w(px(0.))
        .child(
            small(name)
                .text_color(ink::text)
                .font_weight(FontWeight::MEDIUM)
                .min_w(px(0.))
                .truncate(),
        )
        .child(caption(preview(&context, 22)).truncate());
    let mut copy = column().gap(px(2.)).flex_1().min_w(px(0.)).child(line_one);
    if activity_line != AgentState::Running.label() || entry.state != AgentState::Running {
        copy = copy.child(caption(activity_line).truncate());
    }
    let clickable_body = row()
        .flex_1()
        .min_w(px(0.))
        .gap(px(10.))
        .items_center()
        .cursor_pointer()
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(row_a11y_label.clone())
        .tooltip(hint(row_a11y_label))
        .on_press(move || {
            store.visit_monitored_agent(&open_key, &open_path);
        })
        .child(status_dot(6., dot_color))
        .child(copy);

    let mut content = row()
        .w_full()
        .px(px(12.))
        .min_h(px(36.))
        .py(px(6.))
        .gap(px(10.))
        .items_center()
        .hover(|s| s.bg(ink::hover()))
        .child(clickable_body);

    if let Some(action_btn) = primary_action {
        content = content.child(action_btn);
    }

    if first {
        content
    } else {
        column().gap(px(0.)).child(divider_h()).child(content)
    }
}

pub(crate) fn monitor_content(store: Store, _id: u64) -> View {
    let active_filter = store.desktop.monitor_filter;
    let all_entries = computed(move || store.instances.with(|list| project_agents(list)));
    let summary = computed(move || MonitorSummary::from_entries(&all_entries.get()));

    effect(move || {
        if summary.get().external == 0 && active_filter.get_untracked() == MonitorFilter::External {
            active_filter.set(MonitorFilter::All);
        }
    });

    let visible = computed(move || {
        filter_agents(&all_entries.get(), active_filter.get())
            .into_iter()
            .enumerate()
            .map(|(idx, entry)| {
                let host_label = host_label_for_instance(store, &entry.instance_key);
                (entry, host_label, idx == 0)
            })
            .collect::<Vec<_>>()
    });

    let mut header = row().h(px(38.)).px(px(6.)).gap(px(2.)).items_center();
    for tab in CORE_FILTERS {
        header = header.child(filter_pill(tab, summary, active_filter));
    }
    header = header
        .child(when(
            move || summary.get().external > 0,
            move || filter_pill(MonitorFilter::External, summary, active_filter),
        ))
        .child(view().flex_1())
        .child(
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

    let inspecting = move || store.yield_inspect_open.get() && store.current_yield().is_some();
    let empty_all = move || {
        column()
            .items_center()
            .justify_center()
            .p(px(22.))
            .gap(px(8.))
            .child(body("No live Agents").font_weight(FontWeight::MEDIUM))
            .child(
                caption("Local, VM, remote, and external Alan Agents appear here automatically.")
                    .text_color(ink::muted),
            )
            .child(
                row()
                    .pt(px(4.))
                    .gap(px(8.))
                    .child(button_sized(
                        "Open Project",
                        Tone::Primary,
                        BtnSize::Xs,
                        move || {
                            store.pick_project();
                        },
                    ))
                    .child(button_sized(
                        "Scan Hosts",
                        Tone::Plain,
                        BtnSize::Xs,
                        move || {
                            store.scan();
                        },
                    )),
            )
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

    let list_body = scroll().flex_1().min_h(px(0.)).child(
        column()
            .gap(px(0.))
            .child(when(move || all_entries.with(Vec::is_empty), empty_all))
            .child(when(
                move || !all_entries.with(Vec::is_empty) && visible.with(Vec::is_empty),
                empty_filtered,
            ))
            .child(each(
                move || visible.get(),
                |(entry, host_label, first)| {
                    let lead = if *first { '0' } else { '1' };
                    match host_label {
                        Some(host) => format!("{lead}:{}:h:{host}", entry.row_key()),
                        None => format!("{lead}:{}", entry.row_key()),
                    }
                },
                move |item, _| {
                    let (entry, host_label, first) = item.get();
                    render_agent_row(store, entry, host_label, first)
                },
            )),
    );

    column()
        .flex_1()
        .min_h(px(0.))
        .gap(px(0.))
        .child(when(
            move || !inspecting(),
            move || {
                column()
                    .flex_1()
                    .min_h(px(0.))
                    .gap(px(0.))
                    .child(header.clone())
                    .child(divider_h())
                    .child(list_body.clone())
            },
        ))
        .child(when(inspecting, move || render_yield_triage(store)))
}

#[cfg(test)]
mod tests {
    use super::{filter_tab_label, format_agent_activity_line};
    use crate::desktop::agents_monitor::{AgentEntry, AgentSource, AgentState, MonitorFilter};

    fn sample_entry(source: AgentSource, state: AgentState, preview: &str) -> AgentEntry {
        AgentEntry {
            instance_key: "boot-1".into(),
            instance_label: "alan".into(),
            short_id: "boot-1".into(),
            agent_path: "/agent/1".into(),
            path_badge: "root".into(),
            title: "Root".into(),
            source,
            state,
            delegation: None,
            pending_requests: 0,
            first_request_id: None,
            paused_queue_count: 0,
            queue_paused: false,
            preview: preview.into(),
        }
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
        assert_eq!(format_agent_activity_line(&ext), "External control");

        assert_eq!(filter_tab_label(MonitorFilter::All, 0), "All");
        assert_eq!(filter_tab_label(MonitorFilter::NeedsYou, 2), "Needs you 2");
        assert_eq!(filter_tab_label(MonitorFilter::Running, 3), "Running 3");
    }
}
