//! Agent Inspector views (`Context` and `Usage` tabs inside the Agent tile):
//! - `Context`: host mounts and staged Mount Chips, workspace backing, command isolation, Memory Stores and the
//!   Cron Inbox.
//! - `Usage`: session tokens, cost, context window, budget limits and model connections,
//!   each figure shown once.

use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::ActionOutcome;
use nsh_ui_sdk::{
    ButtonParts, ButtonPartsConfig, use_button_parts, use_part, use_revealed_scope_unit,
};
use serde_json::Value;

use crate::agent_bridge::ids;
use crate::components::*;
use crate::model::{IsolationBacking, compact_cost, compact_secs, compact_tokens};
use crate::state::{SettingsTab, StageTab, Store};

pub(crate) fn register_inspector_controls(store: Store) {
    use_revealed_scope_unit(
        move || store.stage_tab.get() == StageTab::Context,
        move || {
            let _ = use_button_parts(
                ButtonPartsConfig::with_args(
                    ids::INSPECTOR_FINDER_MOUNT,
                    "Mount Namespace in Finder",
                    move |_ctx, args| {
                        let key = match args.first() {
                            Some(Value::Object(obj)) => obj
                                .get("instance_key")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty()),
                            Some(Value::String(s)) => Some(s.trim()).filter(|v| !v.is_empty()),
                            _ => None,
                        };
                        let Some(key) = key.map(ToOwned::to_owned) else {
                            return ActionOutcome::Error(
                                "confirmed Finder mount requires explicit `instance_key`".into(),
                            );
                        };
                        let active = untracked(|| {
                            store
                                .instances
                                .with(|list| list.iter().any(|i| i.key() == key))
                        });
                        if !active {
                            return ActionOutcome::Error(format!(
                                "instance `{key}` is no longer active"
                            ));
                        }
                        store.toggle_finder_mount(&key);
                        ActionOutcome::Ok
                    },
                )
                .section("Inspector")
                .confirm("Mount or unmount Alan namespace in Finder?")
                .on_ui_press(move || {
                    if let Some(key) = store.focus.get_untracked() {
                        store.toggle_finder_mount(&key);
                    }
                    Ok(())
                }),
            );
        },
    );
}

pub fn render_context(store: Store) -> View {
    tab_surface(mnt_tab(store))
}

pub fn render_usage(store: Store) -> View {
    tab_surface(usage_tab(store))
}

fn tab_surface(content: View) -> View {
    view()
        .relative()
        .overflow_hidden()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(ink::window)
        .child(content)
}

fn isolation_policy_labels(backing: IsolationBacking) -> (&'static str, Option<&'static str>) {
    match backing {
        IsolationBacking::ReadOnly => ("Read-Only", None),
        IsolationBacking::Shared => ("Shared", None),
        IsolationBacking::Cow => ("Isolated (CoW)", None),
        IsolationBacking::GitWorktree => ("Git worktree", Some("fallback")),
    }
}

fn parse_grant_row(raw: &str) -> (String, String) {
    if let Some((ns, access)) = raw.rsplit_once(" · ") {
        let lower = access.trim().to_ascii_lowercase();
        let mode = match lower.as_str() {
            "rw" | "read_write" | "read-write" => "RW".to_string(),
            "ro" | "read_only" | "read-only" => "RO".to_string(),
            _ => lower,
        };
        (ns.trim().to_string(), mode)
    } else {
        (raw.trim().to_string(), "RO".to_string())
    }
}

fn policy_pill(label: impl IntoReactive<SharedString>) -> View {
    tag(label)
}

fn mnt_tab(store: Store) -> View {
    let body_view = view()
        .flex()
        .flex_col()
        .gap(px(20.0))
        .p(px(16.0))
        .child(project_mounts_section(store))
        .child(memory_section(store))
        .child(inbox_section(store));

    view().flex().flex_col().flex_1().min_h(px(0.0)).child(
        scroll()
            .flex_1()
            .min_h(px(0.0))
            .child(crate::canvas::reading(body_view)),
    )
}

fn project_mounts_section(store: Store) -> View {
    let current = move || {
        store
            .focused()
            .filter(|i| i.snap_current() && i.link == crate::state::Link::Live)
    };
    let backing = move || current().and_then(|i| i.snap.telemetry.isolation);
    let command = move || current().and_then(|i| i.snap.command);
    let is_managed = move || store.focused().is_some_and(|i| i.managed);
    let grants = move || store.focused().map(|i| i.snap.grants).unwrap_or_default();
    let grant_items = move || {
        store
            .focused()
            .map(|i| i.snap.grant_items)
            .unwrap_or_default()
    };
    let jit_leases = move || {
        grant_items()
            .into_iter()
            .filter(|g| g.is_jit_ro_lease())
            .collect::<Vec<_>>()
    };
    let static_grants = move || {
        let items = grant_items();
        if !items.is_empty() {
            items
                .into_iter()
                .filter(|g| !g.is_jit_ro_lease())
                .map(|g| {
                    let mode = g.mode_badge().to_string();
                    (g.namespace_path, mode)
                })
                .collect::<Vec<_>>()
        } else {
            grants()
                .into_iter()
                .map(|raw| parse_grant_row(&raw))
                .collect::<Vec<_>>()
        }
    };

    view()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            row()
                .child(section("Host mounts"))
                .child(view().flex_1())
                .child(button_sized(
                    "+ Mount",
                    Tone::Plain,
                    BtnSize::Xs,
                    move || store.open_mount_picker(),
                )),
        )
        .child(when(
            move || store.focused_project().is_some(),
            move || {
                card()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .child(path(move || {
                        store
                            .focused_project()
                            .map(|p| p.canonical_root_path.display().to_string())
                            .unwrap_or_default()
                    }))
                    .child(
                        row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                caption(move || {
                                    store
                                        .focused_project()
                                        .and_then(|p| p.grant_ref)
                                        .map(|g| format!("grant: {g}"))
                                        .unwrap_or_else(|| "grant: workspace default".into())
                                })
                                .flex_1(),
                            )
                            .child(button_sized(
                                "Remove Project",
                                Tone::Danger,
                                BtnSize::Xs,
                                move || store.request_unbind(),
                            )),
                    )
            },
        ))
        .child(each(
            move || backing().into_iter().collect::<Vec<_>>(),
            |b| *b,
            move |item, _| {
                let (label, subtag) = isolation_policy_labels(item.get());
                row()
                    .gap(px(6.0))
                    .child(caption("Project backing"))
                    .child(view().flex_1())
                    .child(policy_pill(label))
                    .child(caption(subtag.unwrap_or_default()))
            },
        ))
        .child(section("Last completed shell command"))
        .child(when(
            move || command().is_none(),
            || caption("No execution evidence"),
        ))
        .child(each(
            move || {
                command()
                    .into_iter()
                    .flat_map(|c| c.rows())
                    .collect::<Vec<_>>()
            },
            |(label, _)| *label,
            |item, _| {
                row()
                    .gap(px(8.0))
                    .child(caption(item.get().0))
                    .child(view().flex_1())
                    .child(mono_small(move || item.get().1).max_w(px(190.0)))
            },
        ))
        .child(when(
            move || !store.mount_chips.with(Vec::is_empty),
            move || {
                view()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(caption(
                        "Pending Mount Chips (RO default · click toggles RW)",
                    ))
                    .child(each(
                        move || store.mount_chips.get(),
                        |chip| (chip.path.clone(), chip.read_write),
                        move |entry, _| {
                            let chip = entry.get();
                            let toggle_path = chip.path.clone();
                            let remove_path = chip.path.clone();
                            let name = chip.display_name();
                            let full = chip.path.display().to_string();
                            let mode = chip.mode_label();
                            let is_rw = chip.read_write;
                            card()
                                .px(px(8.0))
                                .py(px(6.0))
                                .gap(px(2.0))
                                .child(
                                    row()
                                        .gap(px(6.0))
                                        .child(small(name).font_weight(FontWeight::MEDIUM))
                                        .child(view().flex_1())
                                        .child(button_sized(
                                            mode,
                                            if is_rw { Tone::Primary } else { Tone::Plain },
                                            BtnSize::Xs,
                                            move || store.toggle_mount_chip_rw(&toggle_path),
                                        ))
                                        .child(button_sized(
                                            "×",
                                            Tone::Quiet,
                                            BtnSize::Xs,
                                            move || store.remove_mount_chip(&remove_path),
                                        )),
                                )
                                .child(path(full))
                        },
                    ))
            },
        ))
        .child(when(
            move || store.mount_chips.with(Vec::is_empty),
            || {
                let shortcut = crate::platform_chrome::PlatformChrome::current().shift_mod_key("M");
                caption(format!(
                    "Mount more folders with {shortcut} or /mount. New mounts start read-only."
                ))
            },
        ))
        .child(when(
            move || store.focused().is_some(),
            move || {
                view()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(when(
                        move || !jit_leases().is_empty(),
                        move || {
                            view()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(caption("JIT Read-Only Leases (Workstream-scoped)"))
                                .child(each(
                                    jit_leases,
                                    |g| g.id.clone(),
                                    move |entry, _| {
                                        let lease = entry.get();
                                        let revoke_id = lease.id.clone();
                                        let badge = lease.mode_badge();
                                        let owner = lease
                                            .owner_agent_path()
                                            .unwrap_or_else(|| "workstream".to_string());
                                        card()
                                            .px(px(8.0))
                                            .py(px(6.0))
                                            .gap(px(3.0))
                                            .child(
                                                row()
                                                    .gap(px(6.0))
                                                    .child(path(lease.namespace_path))
                                                    .child(view().flex_1())
                                                    .child(policy_pill(badge))
                                                    .child(button_sized(
                                                        "Revoke",
                                                        Tone::Danger,
                                                        BtnSize::Xs,
                                                        move || {
                                                            store.revoke_host_grant(
                                                                revoke_id.clone(),
                                                            );
                                                        },
                                                    )),
                                            )
                                            .child(caption(format!("{owner} · {}", lease.id)))
                                    },
                                ))
                        },
                    ))
                    .child(when(
                        move || static_grants().is_empty() && jit_leases().is_empty(),
                        || caption("No extra host folders mounted."),
                    ))
                    .child(when(
                        move || !static_grants().is_empty(),
                        move || {
                            view().flex().flex_col().gap(px(3.0)).child(each(
                                static_grants,
                                Clone::clone,
                                move |entry, _| {
                                    let (ns, mode) = entry.get();
                                    row()
                                        .px(px(8.0))
                                        .py(px(4.0))
                                        .rounded(px(crate::components::R_MD))
                                        .border_1()
                                        .border_color(ink::line)
                                        .bg(ink::card)
                                        .gap(px(6.0))
                                        .child(path(ns))
                                        .child(view().flex_1())
                                        .child(policy_pill(mode))
                                },
                            ))
                        },
                    ))
                    .child({
                        let chrome = crate::platform_chrome::PlatformChrome::current();
                        let mounted = move || {
                            store
                                .focus
                                .get()
                                .and_then(|key| store.mounted_paths.with(|m| m.get(&key).cloned()))
                        };
                        let mut actions = row().flex_wrap().gap(px(8.0));
                        if chrome.supports_namespace_reify {
                            let finder_label =
                                move || chrome.mount_action_label(mounted().is_some());
                            let finder_btn = if let Some(parts) =
                                use_part::<ButtonParts>(ids::INSPECTOR_FINDER_MOUNT)
                            {
                                parts.bind_trigger_with_presence(button_sized_view(
                                    finder_label,
                                    Tone::Plain,
                                    BtnSize::Xs,
                                ))
                            } else {
                                button_sized(finder_label, Tone::Plain, BtnSize::Xs, move || {
                                    if let Some(key) = store.focus.get_untracked() {
                                        store.toggle_finder_mount(&key);
                                    }
                                })
                            };
                            actions = actions.child(finder_btn);
                        }
                        column()
                            .pt(px(4.0))
                            .gap(px(6.0))
                            .child(
                                actions
                                    .child(button_sized(
                                        "Copy attach",
                                        Tone::Plain,
                                        BtnSize::Xs,
                                        move || store.copy_attach(),
                                    ))
                                    .child(when(is_managed, move || {
                                        button_sized(
                                            "Stop host",
                                            Tone::Danger,
                                            BtnSize::Xs,
                                            move || {
                                                if let Some(key) = store.focus.get_untracked() {
                                                    store.request_stop(&key);
                                                }
                                            },
                                        )
                                    })),
                            )
                            .child(when(
                                move || mounted().is_some(),
                                move || {
                                    path(move || {
                                        mounted()
                                            .map(|p| p.display().to_string())
                                            .unwrap_or_default()
                                    })
                                },
                            ))
                    })
            },
        ))
        .child(when(
            move || store.focused().is_none() && store.focused_project().is_some(),
            move || {
                caption(move || {
                    if store.is_starting_selected_project() {
                        "Session is starting. Mounts apply when it is ready.".to_string()
                    } else {
                        "Mounts apply when the session starts with your first message.".to_string()
                    }
                })
            },
        ))
}

fn memory_section(store: Store) -> View {
    let entries = move || store.memory_list.get().entries;
    let domains = move || store.memory_list.get().domains;

    view()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(hairline())
        .child(
            row()
                .pt(px(4.0))
                .gap(px(6.0))
                .child(section("Memory"))
                .child(when(
                    move || !entries().is_empty(),
                    move || policy_pill(move || format!("{}", entries().len())),
                ))
                .child(view().flex_1())
                .child(button_sized(
                    "Refresh",
                    Tone::Quiet,
                    BtnSize::Xs,
                    move || store.refresh_memory("all".into(), String::new()),
                ))
                .child(button_sized("Hub", Tone::Plain, BtnSize::Xs, move || {
                    store.open_settings_tab(SettingsTab::Memory)
                })),
        )
        .child(when(
            move || !domains().is_empty(),
            move || caption(move || format!("domains: {}", domains().join(", "))),
        ))
        .child(when(
            move || entries().is_empty(),
            || caption("No memory entries yet."),
        ))
        .child(each(
            move || entries().into_iter().take(12).collect::<Vec<_>>(),
            |e| (e.domain.clone(), e.relative_path.clone(), e.bytes),
            move |item, _| {
                let e = item.get();
                let d_click = e.domain.clone();
                let p_click = e.relative_path.clone();
                let d_sel = e.domain.clone();
                let p_sel = e.relative_path.clone();
                list_row(
                    move || {
                        store
                            .memory_show
                            .get()
                            .is_some_and(|s| s.domain == d_sel && s.relative_path == p_sel)
                    },
                    move || store.inspect_memory(d_click.clone(), p_click.clone()),
                )
                .px(px(6.0))
                .py(px(4.0))
                .child(
                    row()
                        .gap(px(6.0))
                        .child(small(e.relative_path).font_weight(FontWeight::MEDIUM))
                        .child(view().flex_1())
                        .child(caption(format!("{} · {}B", e.domain, e.bytes))),
                )
            },
        ))
        .child(when(
            move || store.memory_show.get().is_some(),
            move || {
                view()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(8.0))
                    .rounded(px(crate::components::R_MD))
                    .border_1()
                    .border_color(ink::line)
                    .bg(ink::well)
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(path(move || {
                                store
                                    .memory_show
                                    .get()
                                    .map(|m| format!("{}/{}", m.domain, m.relative_path))
                                    .unwrap_or_default()
                            }))
                            .child(view().flex_1())
                            .child(button_sized("✕", Tone::Quiet, BtnSize::Xs, move || {
                                store.memory_show.set(None)
                            })),
                    )
                    .child(mono(move || {
                        store
                            .memory_show
                            .get()
                            .map(|m| m.content.chars().take(600).collect::<String>())
                            .unwrap_or_default()
                    }))
            },
        ))
}

// The digest is the outcome of a scheduled run, independent of Process state.
fn inbox_outcome(status: &str) -> &'static str {
    match status {
        "ok" => "ok",
        "warning" => "warning",
        "paused_error" => "paused · error",
        _ => "unknown",
    }
}

fn inbox_section(store: Store) -> View {
    let unread_count = move || store.inbox_report().map_or(0, |r| r.unread_count);
    let entries = move || {
        store
            .inbox_report()
            .map(|r| {
                let pk = r.project_key.clone();
                r.entries
                    .into_iter()
                    .map(|e| (pk.clone(), e))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };

    view()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(hairline())
        .child(
            row()
                .pt(px(4.0))
                .gap(px(6.0))
                .child(section("Inbox"))
                .child(when(
                    move || unread_count() > 0,
                    move || badge(move || unread_count().to_string()),
                ))
                .child(view().flex_1())
                .child(when(
                    move || store.focused_project().is_some(),
                    move || {
                        button_sized("Refresh", Tone::Quiet, BtnSize::Xs, move || {
                            if let Some(p) = store.focused_project() {
                                store.refresh_project_inbox(p.canonical_root_path);
                            }
                        })
                    },
                ))
                .child(each(
                    move || {
                        store
                            .inbox_report()
                            .filter(|r| r.unread_count > 0 && !store.cli_busy.get())
                            .map(|r| r.project_key)
                            .into_iter()
                            .collect::<Vec<_>>()
                    },
                    |key| key.clone(),
                    move |key, _| {
                        let target = key.get();
                        button_sized("Ack all", Tone::Plain, BtnSize::Xs, move || {
                            store.ack_project_inbox(&target);
                        })
                    },
                )),
        )
        .child(when(
            move || entries().is_empty(),
            move || caption(move || store.inbox_caption().to_string()),
        ))
        .child(each(
            entries,
            |(pk, e)| (pk.clone(), e.run_id.clone(), e.digested_at.clone()),
            move |entry, idx| {
                let (_, e) = entry.get();
                let is_unread = e.digested_at.is_none();
                let meta = [
                    e.stream_name.as_deref(),
                    Some(e.run_id.as_str()),
                    Some(e.created_at.as_str()),
                ]
                .into_iter()
                .flatten()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
                let meta_check = meta.clone();
                view()
                    .flex()
                    .flex_col()
                    .gap(px(0.0))
                    .child(when(move || idx.get() > 0, hairline))
                    .child(
                        view()
                            .flex()
                            .flex_col()
                            .gap(px(2.5))
                            .py(px(6.0))
                            .child(
                                row()
                                    .gap(px(6.0))
                                    .child(small(e.workflow_id).font_weight(FontWeight::MEDIUM))
                                    .child(tag(inbox_outcome(&e.status)))
                                    .child(view().flex_1())
                                    .child(if is_unread {
                                        caption("unread").text_color(ink::accent)
                                    } else {
                                        caption("read")
                                    }),
                            )
                            .child(caption(e.summary))
                            .child(when(
                                move || !meta_check.is_empty(),
                                move || path(meta.clone()),
                            )),
                    )
            },
        ))
}

#[derive(Clone, Debug, PartialEq)]
struct UsageLine {
    label: &'static str,
    value: String,
    ratio: Option<f32>,
}

fn ratio(used: u64, limit: u64) -> Option<f32> {
    (limit > 0).then(|| used as f32 / limit as f32)
}

fn usage_lines(i: &crate::state::Instance) -> (Vec<UsageLine>, Vec<UsageLine>) {
    let mut tokens = Vec::new();
    if let Some(u) = &i.snap.usage {
        if u.context_window > 0 {
            tokens.push(UsageLine {
                label: "Context window",
                value: format!(
                    "{} / {}",
                    compact_tokens(u.context_tokens),
                    compact_tokens(u.context_window)
                ),
                ratio: ratio(u.context_tokens, u.context_window),
            });
        }
        tokens.push(UsageLine {
            label: "Input",
            value: compact_tokens(u.session_input_tokens),
            ratio: None,
        });
        if let Some(cached) = u.session_cached_input_tokens {
            tokens.push(UsageLine {
                label: "Cached input",
                value: compact_tokens(cached),
                ratio: None,
            });
        }
        tokens.push(UsageLine {
            label: "Output",
            value: compact_tokens(u.session_output_tokens),
            ratio: None,
        });
        if let Some(reasoning) = u.reasoning_tokens {
            tokens.push(UsageLine {
                label: "Reasoning (last turn)",
                value: compact_tokens(reasoning),
                ratio: None,
            });
        }
        tokens.push(UsageLine {
            label: "Session total",
            value: compact_tokens(u.session_tokens()),
            ratio: None,
        });
        if let Some(cost) = u.session_cost_usd {
            tokens.push(UsageLine {
                label: "Session cost",
                value: compact_cost(cost),
                ratio: None,
            });
        }
    }
    let limits = i
        .snap
        .budget
        .as_ref()
        .map(|b| {
            vec![
                UsageLine {
                    label: "Run time",
                    value: if b.max_secs > 0 {
                        format!(
                            "{} / {}",
                            compact_secs(b.elapsed_secs),
                            compact_secs(b.max_secs)
                        )
                    } else {
                        format!("{} / unlimited", compact_secs(b.elapsed_secs))
                    },
                    ratio: (b.max_secs > 0)
                        .then(|| ratio(b.elapsed_secs, b.max_secs))
                        .flatten(),
                },
                UsageLine {
                    label: "Tool calls",
                    value: if b.max_tool_calls > 0 {
                        format!("{} / {}", b.tool_calls, b.max_tool_calls)
                    } else {
                        format!("{} / unlimited", b.tool_calls)
                    },
                    ratio: ratio(b.tool_calls, b.max_tool_calls),
                },
                UsageLine {
                    label: "Model calls",
                    value: if b.max_model_calls > 0 {
                        format!("{} / {}", b.model_calls, b.max_model_calls)
                    } else {
                        format!("{} / unlimited", b.model_calls)
                    },
                    ratio: ratio(b.model_calls, b.max_model_calls),
                },
            ]
        })
        .unwrap_or_default();
    (tokens, limits)
}

fn usage_group_reactive(
    heading: &'static str,
    lines: impl Fn() -> Vec<UsageLine> + Copy + 'static,
) -> View {
    view().child(when(
        move || !lines().is_empty(),
        move || {
            column().gap(px(6.0)).child(section(heading)).child(
                card().px(px(12.0)).py(px(4.0)).gap(px(0.0)).child(each(
                    lines,
                    |line: &UsageLine| line.label,
                    |item, idx| {
                        let label = item.with_untracked(|l| l.label);
                        column()
                            .gap(px(0.0))
                            .child(when(move || idx.get() > 0, hairline))
                            .child(
                                column()
                                    .gap(px(5.0))
                                    .py(px(8.0))
                                    .child(
                                        row()
                                            .gap(px(8.0))
                                            .child(small(label))
                                            .child(view().flex_1())
                                            .child(
                                                mono_small(move || item.get().value)
                                                    .text_color(ink::text),
                                            ),
                                    )
                                    .child(when(
                                        move || item.get().ratio.is_some(),
                                        move || meter(move || item.get().ratio.unwrap_or(0.0)),
                                    )),
                            )
                    },
                )),
            )
        },
    ))
}

fn usage_tab(store: Store) -> View {
    let body_view = view().child(each(
        move || {
            store
                .focused()
                .map(|i| vec![i.key().to_string()])
                .unwrap_or_default()
        },
        Clone::clone,
        move |_, _| {
            let tokens = move || {
                store
                    .focused()
                    .map(|i| usage_lines(&i).0)
                    .unwrap_or_default()
            };
            let limits = move || {
                store
                    .focused()
                    .map(|i| usage_lines(&i).1)
                    .unwrap_or_default()
            };
            column()
                .gap(px(16.0))
                .p(px(16.0))
                .child(when(
                    move || tokens().is_empty() && limits().is_empty(),
                    || card().p(px(12.0)).child(small("No usage reported yet.")),
                ))
                .child(usage_group_reactive("Tokens", tokens))
                .child(usage_group_reactive("Limits", limits))
                .child(
                    card()
                        .p(px(12.0))
                        .child(crate::settings::routing::usage_routing_section(store)),
                )
        },
    ));
    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(when(
            move || store.focused().is_none(),
            || {
                view().p(px(16.0)).child(
                    card()
                        .p(px(12.0))
                        .child(small("Usage appears once a session is running.")),
                )
            },
        ))
        .child(
            scroll()
                .flex_1()
                .min_h(px(0.0))
                .child(crate::canvas::reading(body_view)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passive_run_outcomes_are_never_relabelled_as_idle() {
        assert_eq!(inbox_outcome("warning"), "warning");
        assert_eq!(inbox_outcome("paused_error"), "paused · error");
        assert_eq!(inbox_outcome("ok"), "ok");
        assert_eq!(inbox_outcome("new"), "unknown");
    }

    #[test]
    fn isolation_labels_use_mechanism_first_terms_and_fallback_subtag() {
        assert_eq!(
            isolation_policy_labels(IsolationBacking::ReadOnly),
            ("Read-Only", None)
        );
        assert_eq!(
            isolation_policy_labels(IsolationBacking::Shared),
            ("Shared", None)
        );
        assert_eq!(
            isolation_policy_labels(IsolationBacking::Cow),
            ("Isolated (CoW)", None)
        );
        assert_eq!(
            isolation_policy_labels(IsolationBacking::GitWorktree),
            ("Git worktree", Some("fallback"))
        );
    }

    #[test]
    fn grant_rows_normalize_cleanly() {
        assert_eq!(
            parse_grant_row("/mnt/host/notes · read_only"),
            ("/mnt/host/notes".to_string(), "RO".to_string())
        );
        assert_eq!(
            parse_grant_row("/mnt/host/repo · read_write"),
            ("/mnt/host/repo".to_string(), "RW".to_string())
        );
    }

    #[test]
    fn budget_limits_format_unlimited_execution_seconds_cleanly() {
        let mut inst = crate::agent_bridge::tests::mock_live_instance("b", "/agent/1", "/agent/1");
        inst.snap.budget = Some(crate::model::Budget {
            elapsed_secs: 42,
            max_secs: 0,
            tool_calls: 3,
            max_tool_calls: 50,
            model_calls: 2,
            max_model_calls: 0,
        });
        let (_, limits) = usage_lines(&inst);
        assert_eq!(limits.len(), 3);
        assert_eq!(limits[0].label, "Run time");
        assert_eq!(limits[0].value, "42s / unlimited");
        assert_eq!(limits[0].ratio, None);
        assert_eq!(limits[1].label, "Tool calls");
        assert_eq!(limits[1].value, "3 / 50");
        assert!(limits[1].ratio.is_some());
        assert_eq!(limits[2].label, "Model calls");
        assert_eq!(limits[2].value, "2 / unlimited");
        assert_eq!(limits[2].ratio, None);
    }
}
