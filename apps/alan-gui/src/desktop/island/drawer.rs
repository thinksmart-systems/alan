//! Anchored notification, agent list, and single-request review.

use super::{
    host_label_for_instance, notification,
    yield_strip::{bind_panel_motion, render_compact_yield_strip, render_yield_triage},
};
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
    tactile,
};
use nsh_core::prelude::*;

type ColorFn = fn() -> Hsla;

const DRAWER_MAX_W: f32 = 440.;
const DRAWER_MIN_W: f32 = 300.;
const DRAWER_MARGIN: f32 = 24.;
const DRAWER_ENTER_MS: f32 = 180.;
const DRAWER_EXIT_MS: f32 = 110.;
const REDUCED_EXIT_MS: f32 = 110.;

const CORE_FILTERS: [MonitorFilter; 3] = [
    MonitorFilter::All,
    MonitorFilter::NeedsYou,
    MonitorFilter::Running,
];

fn drawer_width(window_width: f32) -> f32 {
    (window_width - DRAWER_MARGIN).clamp(DRAWER_MIN_W, DRAWER_MAX_W)
}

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
            store.desktop.agents_monitor.set(false);
            store.reveal_process(&open_key, &open_path);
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

fn render_expanded_drawer(store: Store, progress: AnimatedValue, interactive: Memo<bool>) -> View {
    let active_filter = store.desktop.monitor_filter;
    let close = move || {
        store.yield_inspect_open.set(false);
        store.desktop.agents_monitor.set(false);
    };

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
                            close();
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

    let list_body = scroll().max_h(px(340.)).child(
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

    let panel = column()
        .w(move || px(drawer_width(store.window_width.get())))
        .gap(px(0.))
        .rounded(px(14.))
        .overflow_hidden()
        .border_1()
        .border_color(ink::line)
        .shadow(floating())
        .bg(ink::card)
        .pointer_events(move || {
            if interactive.get() {
                PointerEvents::Auto
            } else {
                PointerEvents::None
            }
        })
        .child(when(
            move || !inspecting(),
            move || {
                column()
                    .gap(px(0.))
                    .child(header.clone())
                    .child(divider_h())
                    .child(list_body.clone())
            },
        ))
        .child(when(inspecting, move || render_yield_triage(store)));
    // Transparent click-outside dismissal layer (no heavy grey desktop flash).
    let dismiss_layer = view()
        .absolute()
        .inset_0()
        .pointer_events(move || {
            if interactive.get() {
                PointerEvents::Auto
            } else {
                PointerEvents::None
            }
        })
        .on_press(close);

    view()
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(4.))
        .pointer_events(PointerEvents::BoxNone)
        .child(dismiss_layer)
        .child(bind_panel_motion(panel, &progress))
}

fn drive_enter(progress: &AnimatedValue) {
    if reduce_motion() {
        drop(progress.timing(1.0, tactile::REDUCED_FADE_MS, Easing::EaseOut));
    } else {
        drop(progress.spring(1.0, tactile::spring(DRAWER_ENTER_MS)));
    }
}

fn drive_exit(
    progress: &AnimatedValue,
    mounted: Signal<bool>,
    gen_store: Stored<u64>,
    want_open: Memo<bool>,
) {
    let mut target_gen = 0u64;
    gen_store.with(|g| {
        *g = g.wrapping_add(1);
        target_gen = *g;
    });
    let exit_ms = if reduce_motion() {
        REDUCED_EXIT_MS
    } else {
        DRAWER_EXIT_MS
    };
    drop(progress.timing(0.0, exit_ms, Easing::EaseOut));
    drop(set_timeout(
        std::time::Duration::from_millis(exit_ms as u64),
        move || {
            if gen_store.with(|g| *g == target_gen) && !want_open.try_get().unwrap_or(false) {
                let _ = mounted.try_set(false);
            }
        },
    ));
}

/// Anchored Island overlay rendered directly beneath the centered Dynamic Island.
///
/// Mutually exclusive between Mode A (Compact Floating Yield Strip when the
/// expanded drawer is closed and an undismissed background Yield is pending)
/// and Mode B (Expanded Minimalist Island Drawer when `agents_monitor` is open).
pub(crate) fn island_overlay(store: Store) -> View {
    let d = store.desktop;
    let dismissed = signal(Vec::<String>::new());
    let pending = computed(move || store.background_attention());
    effect(move || {
        pending.with(|items| {
            let pending_id = |id: &String| items.iter().any(|a| a.identity() == *id);
            if !dismissed.with_untracked(|ids| ids.iter().all(pending_id)) {
                dismissed.update(|ids| ids.retain(pending_id));
            }
        });
    });
    let want_drawer = computed(move || d.agents_monitor.get());
    // A disappearing request must not expose the next request under the pointer.
    effect(move || {
        if !store.yield_inspect_open.get() {
            return;
        }
        let selected = store.yield_selection.get();
        if !want_drawer.get()
            || selected.is_some_and(|id| !store.attention().iter().any(|a| a.identity() == id))
        {
            store.yield_inspect_open.set(false);
            store.answer_draft.set(String::new());
        }
    });
    let mounted_drawer = signal(want_drawer.get_untracked());
    let drawer_progress = animated_value(if want_drawer.get_untracked() {
        1.0
    } else {
        0.0
    });
    let drawer_gen = stored(0u64);
    let drawer_prev = stored(want_drawer.get_untracked());

    effect(move || {
        let open = want_drawer.get();
        let prev = drawer_prev.with(|p| *p);
        if open == prev {
            return;
        }
        drawer_prev.replace(open);
        if open {
            drawer_gen.with(|g| *g = g.wrapping_add(1));
            mounted_drawer.set(true);
            drive_enter(&drawer_progress);
        } else {
            drive_exit(&drawer_progress, mounted_drawer, drawer_gen, want_drawer);
        }
    });

    let current = computed(move || {
        pending.with(|items| dismissed.with(|hidden| notification(items, hidden).cloned()))
    });
    let want_strip = computed(move || current.with(Option::is_some) && !want_drawer.get());
    let mounted_strip = signal(want_strip.get_untracked());
    let strip_progress = animated_value(if want_strip.get_untracked() { 1.0 } else { 0.0 });
    let strip_gen = stored(0u64);
    let strip_prev = stored(want_strip.get_untracked());

    effect(move || {
        let open = want_strip.get();
        let drawer_opening = want_drawer.get();
        let prev = strip_prev.with(|p| *p);
        if open == prev {
            return;
        }
        strip_prev.replace(open);
        if open {
            strip_gen.with(|g| *g = g.wrapping_add(1));
            mounted_strip.set(true);
            drive_enter(&strip_progress);
        } else if drawer_opening {
            // Immediate handoff into Mode B so YIELD_* parts never mount twice.
            strip_gen.with(|g| *g = g.wrapping_add(1));
            strip_progress.set(0.0);
            mounted_strip.set(false);
        } else {
            drive_exit(&strip_progress, mounted_strip, strip_gen, want_strip);
        }
    });

    let mode_a = when(
        move || mounted_strip.get(),
        move || render_compact_yield_strip(store, dismissed, current, strip_progress, want_strip),
    );
    let mode_b = when(
        move || mounted_drawer.get(),
        move || render_expanded_drawer(store, drawer_progress, want_drawer),
    );

    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .child(mode_b)
        .child(mode_a)
}

#[cfg(test)]
mod tests {
    use super::{drawer_width, filter_tab_label, format_agent_activity_line};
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
    fn drawer_width_clamps_cleanly_on_narrow_and_wide_windows() {
        assert_eq!(drawer_width(1280.), 440.);
        assert_eq!(drawer_width(464.), 440.);
        assert_eq!(drawer_width(420.), 396.);
        assert_eq!(drawer_width(280.), 300.);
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
