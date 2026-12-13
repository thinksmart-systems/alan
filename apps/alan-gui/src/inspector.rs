//! Inspector (`320px`, collapsed by default, `⌘I`) with three tabs:
//! - `Context`: host mounts and staged Mount Chips, isolation policy, Memory Stores and the
//!   Cron Inbox.
//! - `Usage`: session tokens, cost, context window, budget limits and model connections,
//!   each figure shown once.
//! - `Files`: read-only aP namespace browser and `Mount in Finder` (`alan ns reify`).

use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{ActionOutcome, OffPageDescriptor};
use nsh_ui_sdk::{
    ButtonParts, ButtonPartsConfig, DisclosureParts, DisclosurePartsConfig, InputPartsConfig,
    SwitchPartsConfig, TabsParts, TabsPartsConfig, use_button_parts, use_disclosure_parts,
    use_input_parts, use_part, use_revealed_scope_unit, use_switch_parts, use_tabs_parts,
};
use serde_json::Value;

use crate::agent_bridge::{ids, record_parts_handle};
use crate::components::*;
use crate::model::{IsolationBacking, compact_cost, compact_secs, compact_tokens};
use crate::state::{DrawerTab, SettingsTab, Store};
use crate::tactile;
use nsh_ui_sdk::AgentChoice;

/// Registers Right Inspector semantic controls: live `INSPECTOR_PINNED` & `INSPECTOR_OPEN`
/// (`use_disclosure_parts`) plus `use_revealed_scope_unit`-scoped `INSPECTOR_TAB`,
/// `INSPECTOR_FS_PATH`, and `INSPECTOR_FINDER_MOUNT`.
pub(crate) fn register_inspector_controls(store: Store) {
    let pinned = use_switch_parts(
        SwitchPartsConfig::new(
            ids::INSPECTOR_PINNED,
            "Pin Inspector",
            move || untracked(|| store.drawer_pinned.try_get()).unwrap_or(false),
            move |pin| {
                store.drawer_pinned.set(pin);
                if pin && !store.drawer_open.get_untracked() {
                    store.open_drawer(store.drawer_tab.get_untracked());
                }
                Ok(())
            },
        )
        .section("Inspector"),
    );
    record_parts_handle(pinned.handle());

    let inspector_open = use_disclosure_parts(
        DisclosurePartsConfig::new(
            ids::INSPECTOR_OPEN,
            "Right Inspector",
            move || untracked(|| store.drawer_open.try_get()).unwrap_or(false),
            move |open| {
                if open {
                    store.open_drawer(store.drawer_tab.get_untracked());
                } else {
                    store.close_drawer();
                }
                Ok(())
            },
        )
        .section("Inspector")
        .reveals(true)
        .off_page(vec![
            OffPageDescriptor::new("tabs")
                .id(ids::INSPECTOR_TAB)
                .label("Inspector Tab")
                .section("Inspector")
                .closed(true)
                .reveals(true)
                .items(DrawerTab::agent_items())
                .actions(["setValue"]),
            OffPageDescriptor::new("input")
                .id(ids::INSPECTOR_FS_PATH)
                .label("Namespace Filesystem Path")
                .section("Inspector")
                .actions(["setValue", "clear"]),
            OffPageDescriptor::new("button")
                .id(ids::INSPECTOR_FINDER_MOUNT)
                .label("Mount Namespace in Finder")
                .section("Inspector")
                .confirm("Mount or unmount Alan namespace in Finder?")
                .actions(["press"]),
        ]),
    );
    record_parts_handle(inspector_open.handle());

    use_revealed_scope_unit(
        move || store.drawer_open.get(),
        move || {
            let tab = use_tabs_parts(
                TabsPartsConfig::from_choice(
                    ids::INSPECTOR_TAB,
                    "Inspector Tab",
                    store.drawer_tab,
                    move |next| {
                        store.open_drawer(next);
                        Ok(())
                    },
                )
                .section("Inspector")
                .reveal_by(ids::INSPECTOR_OPEN, true),
            );
            record_parts_handle(tab.handle());

            let fs_path = use_input_parts(
                InputPartsConfig::new(
                    ids::INSPECTOR_FS_PATH,
                    "Namespace Filesystem Path",
                    move || untracked(|| store.fs_path.try_get()).unwrap_or_default(),
                    move |next| {
                        let path = if next.trim().is_empty() { "/" } else { next };
                        store.browse_fs(path.to_string());
                        Ok(())
                    },
                )
                .section("Inspector")
                .reveal_by(ids::INSPECTOR_OPEN, true)
                .on_clear(move || {
                    store.browse_fs("/".to_string());
                    Ok(())
                }),
            );
            record_parts_handle(fs_path.handle());

            let finder_mount = use_button_parts(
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
                .reveal_by(ids::INSPECTOR_OPEN, true)
                .confirm("Mount or unmount Alan namespace in Finder?")
                .on_ui_press(move || {
                    if let Some(key) = store.focus.get_untracked() {
                        store.toggle_finder_mount(&key);
                    }
                    Ok(())
                }),
            );
            record_parts_handle(finder_mount.handle());
        },
    );
}

pub fn render(store: Store) -> View {
    let open_parts = use_part::<DisclosureParts>(ids::INSPECTOR_OPEN);
    let tab_parts = use_part::<TabsParts>(ids::INSPECTOR_TAB);

    let tab = |label: &'static str, tab: DrawerTab| {
        let active = move || store.drawer_tab.get() == tab;
        if let Some(tabs) = &tab_parts {
            tabs.bind_trigger(segment_view(label, active), tab.to_wire(), label)
        } else {
            segment(label, active, move || store.open_drawer(tab))
        }
    };
    let mut tabs_bar = segmented_bar()
        .child(tab("Context", DrawerTab::Mnt))
        .child(tab("Usage", DrawerTab::Usage))
        .child(tab("Files", DrawerTab::Fs));
    if let Some(tabs) = &tab_parts {
        tabs_bar = tabs.bind_list(tabs_bar);
    }

    let header = row()
        .h(px(44.0))
        .px(px(12.0))
        .gap(px(8.0))
        .child(tabs_bar)
        .child(view().flex_1())
        .child(button_sized("✕", Tone::Quiet, BtnSize::Xs, move || {
            store.close_drawer()
        }));

    let mut panel = view()
        .relative()
        .overflow_hidden()
        .flex()
        .flex_col()
        .w(px(320.0))
        .flex_shrink_0()
        .bg(ink::panel())
        .child(header)
        .child(divider_h())
        .child(when(
            move || store.drawer_tab.get() == DrawerTab::Mnt,
            move || mnt_tab(store),
        ))
        .child(when(
            move || store.drawer_tab.get() == DrawerTab::Usage,
            move || usage_tab(store),
        ))
        .child(when(
            move || store.drawer_tab.get() == DrawerTab::Fs,
            move || fs_tab(store),
        ));
    if let Some(open) = &open_parts {
        panel = open.bind_content(panel);
    }

    tactile::reveal(panel, 10.0, 0.0, None, tactile::CARD_MS, false)
}

fn isolation_policy_labels(backing: IsolationBacking) -> (&'static str, Option<&'static str>) {
    match backing {
        IsolationBacking::ReadOnly => ("Read-Only", None),
        IsolationBacking::Shared => ("Shared", None),
        IsolationBacking::Cow => ("Isolated (CoW)", None),
        IsolationBacking::GitWorktree => ("Isolated (CoW)", Some("backing: git-worktree")),
    }
}

fn isolation_from_write_mode(raw: &str) -> IsolationBacking {
    match raw.trim().to_ascii_lowercase().as_str() {
        "git_worktree" | "git-worktree" => IsolationBacking::GitWorktree,
        "worktree" | "cow" | "native_cow" | "clonefile" | "ficlone" | "isolated_cow"
        | "isolated" => IsolationBacking::Cow,
        "shared_queue" | "shared" | "rw" | "read_write" => IsolationBacking::Shared,
        _ => IsolationBacking::ReadOnly,
    }
}

fn active_isolation_policy(store: Store) -> Option<IsolationBacking> {
    if let Some(inst) = store.focused() {
        if let Some(backing) = inst.snap.telemetry.isolation {
            return Some(backing);
        }
        if let Some(backing) = inst
            .snap
            .branches
            .iter()
            .find(|b| b.status == "selected")
            .and_then(|b| b.backing_kind)
            .or_else(|| inst.snap.branches.iter().find_map(|b| b.backing_kind))
        {
            return Some(backing);
        }
    }
    store.focused_project().and_then(|p| {
        p.streams
            .iter()
            .find(|s| s.state != "archived")
            .map(|s| isolation_from_write_mode(&s.write_mode))
    })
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

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(scroll().flex_1().min_h(px(0.0)).child(body_view))
}

fn project_mounts_section(store: Store) -> View {
    let is_managed = move || store.focused().is_some_and(|i| i.managed);
    let grants = move || store.focused().map(|i| i.snap.grants).unwrap_or_default();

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
                    .p(px(10.0))
                    .gap(px(4.0))
                    .child(path(move || {
                        store
                            .focused_project()
                            .map(|p| p.canonical_root_path.display().to_string())
                            .unwrap_or_default()
                    }))
                    .child(caption(move || {
                        store
                            .focused_project()
                            .and_then(|p| p.grant_ref)
                            .map(|g| format!("grant: {g}"))
                            .unwrap_or_else(|| "grant: workspace default".into())
                    }))
                    .child(when(
                        move || active_isolation_policy(store).is_some(),
                        move || {
                            let policy = active_isolation_policy(store)
                                .unwrap_or(IsolationBacking::ReadOnly);
                            let (label, subtag) = isolation_policy_labels(policy);
                            row()
                                .pt(px(2.0))
                                .gap(px(6.0))
                                .child(caption("Policy"))
                                .child(view().flex_1())
                                .child(policy_pill(label))
                                .child(when(
                                    move || subtag.is_some(),
                                    move || caption(subtag.unwrap_or_default()),
                                ))
                        },
                    ))
            },
        ))
        .child(when(
            move || store.focused_project().is_none() && store.focused().is_some(),
            move || {
                row()
                    .gap(px(6.0))
                    .child(caption("Isolation"))
                    .child(view().flex_1())
                    .child(when(
                        move || active_isolation_policy(store).is_some(),
                        move || {
                            let policy = active_isolation_policy(store)
                                .unwrap_or(IsolationBacking::ReadOnly);
                            let (label, subtag) = isolation_policy_labels(policy);
                            row().gap(px(4.0)).child(policy_pill(label)).child(when(
                                move || subtag.is_some(),
                                move || caption(subtag.unwrap_or_default()),
                            ))
                        },
                    ))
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
            || caption("Mount more folders with ⌘⇧M or /mount. New mounts start read-only."),
        ))
        .child(when(
            move || store.focused().is_some(),
            move || {
                view()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(when(
                        move || grants().is_empty(),
                        || caption("No extra host folders mounted."),
                    ))
                    .child(when(
                        move || !grants().is_empty(),
                        move || {
                            view().flex().flex_col().gap(px(3.0)).child(each(
                                grants,
                                Clone::clone,
                                move |entry, _| {
                                    let (ns, mode) = parse_grant_row(&entry.get());
                                    row()
                                        .px(px(8.0))
                                        .py(px(4.0))
                                        .rounded(px(5.0))
                                        .border_1()
                                        .border_color(ink::line())
                                        .bg(ink::card())
                                        .gap(px(6.0))
                                        .child(path(ns))
                                        .child(view().flex_1())
                                        .child(policy_pill(mode))
                                },
                            ))
                        },
                    ))
                    .child(
                        row()
                            .pt(px(2.0))
                            .gap(px(6.0))
                            .child(button_sized(
                                "Copy attach",
                                Tone::Plain,
                                BtnSize::Xs,
                                move || store.copy_attach(),
                            ))
                            .child(when(is_managed, move || {
                                button_sized("Stop host", Tone::Danger, BtnSize::Xs, move || {
                                    if let Some(key) = store.focus.get_untracked() {
                                        store.request_stop(&key);
                                    }
                                })
                            })),
                    )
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
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(ink::line())
                    .bg(ink::well())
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

fn inbox_section(store: Store) -> View {
    let unread_count = move || {
        store
            .project_inbox
            .get()
            .map(|r| r.unread_count)
            .unwrap_or_else(|| {
                store
                    .focused_project()
                    .map(|p| p.unread_inbox_count)
                    .unwrap_or(0)
            })
    };
    let entries = move || {
        store
            .project_inbox
            .get()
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
                .child(when(
                    move || unread_count() > 0 && store.focused_project().is_some(),
                    move || {
                        button_sized("Ack all", Tone::Plain, BtnSize::Xs, move || {
                            if let Some(p) = store.focused_project() {
                                store.ack_project_inbox(p.canonical_root_path);
                            }
                        })
                    },
                )),
        )
        .child(when(
            move || entries().is_empty(),
            || caption("No scheduled runs have reported yet."),
        ))
        .child(each(
            entries,
            |(pk, e)| (pk.clone(), e.run_id.clone(), e.digested_at.clone()),
            move |entry, idx| {
                let (_, e) = entry.get();
                let is_unread = e.digested_at.is_none();
                let meta = match (&e.schedule_name, e.evidence_ref.trim().is_empty()) {
                    (Some(sched), false) => format!("{sched} · {}", e.evidence_ref),
                    (Some(sched), true) => sched.clone(),
                    (None, false) => e.evidence_ref.clone(),
                    (None, true) => e.created_at.clone(),
                };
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
                                    .child(status(move || e.status.clone()))
                                    .child(view().flex_1())
                                    .child(if is_unread {
                                        caption("unread").text_color(ink::accent())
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
            value: compact_tokens(u.session_tokens),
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
    let mut limits = Vec::new();
    if let Some(b) = &i.snap.budget {
        limits.push(UsageLine {
            label: "Run time",
            value: format!(
                "{} / {}",
                compact_secs(b.elapsed_secs),
                compact_secs(b.max_secs)
            ),
            ratio: ratio(b.elapsed_secs, b.max_secs),
        });
        limits.push(UsageLine {
            label: "Tool calls",
            value: format!("{} / {}", b.tool_calls, b.max_tool_calls),
            ratio: ratio(b.tool_calls, b.max_tool_calls),
        });
        limits.push(UsageLine {
            label: "Model calls",
            value: format!("{} / {}", b.model_calls, b.max_model_calls),
            ratio: ratio(b.model_calls, b.max_model_calls),
        });
    }
    (tokens, limits)
}

fn usage_line_view(line: UsageLine) -> View {
    let mut col = column().gap(px(4.0)).py(px(6.0)).child(
        row()
            .child(small(line.label))
            .child(view().flex_1())
            .child(mono_small(line.value).text_color(ink::text())),
    );
    if let Some(r) = line.ratio {
        col = col.child(meter(move || r));
    }
    col
}

fn usage_group(heading: &'static str, lines: Vec<UsageLine>) -> View {
    let mut col = column().gap(px(0.0)).child(section(heading).pb(px(4.0)));
    for line in lines {
        col = col.child(usage_line_view(line));
    }
    col
}

fn usage_tab(store: Store) -> View {
    let body_view = view().child(each(
        move || {
            store
                .focused()
                .map(|i| {
                    let (tokens, limits) = usage_lines(&i);
                    vec![(
                        i.key().to_string(),
                        tokens,
                        limits,
                        i.snap.llm_summary.clone(),
                    )]
                })
                .unwrap_or_default()
        },
        |entry| format!("{entry:?}"),
        move |item, _| {
            let (_, tokens, limits, llm) = item.get();
            let mut col = column().gap(px(20.0)).p(px(16.0));
            if tokens.is_empty() && limits.is_empty() {
                col = col.child(small("No usage reported yet."));
            }
            if !tokens.is_empty() {
                col = col.child(usage_group("Tokens", tokens));
            }
            if !limits.is_empty() {
                col = col.child(usage_group("Limits", limits));
            }
            let connections: Vec<(String, String)> = llm
                .iter()
                .filter_map(|s| s.split_once(": "))
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .collect();
            if !connections.is_empty() {
                let mut group = column().gap(px(8.0)).child(section("Model connections"));
                for (k, v) in connections {
                    let label = match k.as_str() {
                        "accounts" => "Accounts",
                        "pools" => "Pools",
                        "connections" => "Connections",
                        _ => "Other",
                    };
                    group = group.child(
                        column()
                            .gap(px(2.0))
                            .child(small(label))
                            .child(mono_small(v).text_color(ink::text())),
                    );
                }
                col = col.child(group);
            }
            col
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
                view()
                    .p(px(16.0))
                    .child(small("Usage appears once a session is running."))
            },
        ))
        .child(scroll().flex_1().min_h(px(0.0)).child(body_view))
}

fn fs_tab(store: Store) -> View {
    let mounted = move || {
        store
            .focus
            .get()
            .and_then(|k| store.mounted_paths.with(|m| m.get(&k).cloned()))
    };

    let quick = row()
        .gap(px(4.0))
        .child(button_sized("/", Tone::Plain, BtnSize::Xs, move || {
            store.browse_fs("/".into())
        }))
        .child(button_sized("/proc", Tone::Plain, BtnSize::Xs, move || {
            store.browse_fs("/proc".into())
        }))
        .child(button_sized(
            "/agent",
            Tone::Plain,
            BtnSize::Xs,
            move || store.browse_fs("/agent".into()),
        ))
        .child(button_sized("/mnt", Tone::Plain, BtnSize::Xs, move || {
            store.browse_fs("/mnt".into())
        }))
        .child(view().flex_1())
        .child(button_sized("Up", Tone::Plain, BtnSize::Xs, move || {
            let cur = store.fs_path.get_untracked();
            store.browse_fs(parent_ns_path(&cur));
        }));

    let is_unlaunched = move || store.focused().is_none();

    let tree = view()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(12.0))
        .child(when(is_unlaunched, move || {
            view()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .py(px(6.0))
                .child(small(move || {
                    if store.is_starting_selected_project() {
                        "Root is starting… /fs namespace will mount automatically.".to_string()
                    } else if store.focused_project().is_some() {
                        "Project is idle — submit a prompt to inspect the live /fs namespace."
                            .to_string()
                    } else {
                        "Select a project or attach a running Alan instance to browse /fs."
                            .to_string()
                    }
                }))
        }))
        .child(when(
            move || !is_unlaunched(),
            move || {
                card()
                    .p(px(8.0))
                    .gap(px(5.0))
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(section("Namespace"))
                            .child(view().flex_1())
                            .child({
                                let finder_btn_view = button_sized_view(
                                    move || {
                                        if mounted().is_some() {
                                            "Unmount"
                                        } else {
                                            "Mount in Finder"
                                        }
                                    },
                                    Tone::Plain,
                                    BtnSize::Xs,
                                );
                                if let Some(parts) =
                                    use_part::<ButtonParts>(ids::INSPECTOR_FINDER_MOUNT)
                                {
                                    parts.bind_trigger(finder_btn_view)
                                } else {
                                    button_sized(
                                        move || {
                                            if mounted().is_some() {
                                                "Unmount"
                                            } else {
                                                "Mount in Finder"
                                            }
                                        },
                                        Tone::Plain,
                                        BtnSize::Xs,
                                        move || {
                                            if let Some(key) = store.focus.get_untracked() {
                                                store.toggle_finder_mount(&key);
                                            }
                                        },
                                    )
                                }
                            }),
                    )
                    .child(when(
                        move || mounted().is_some(),
                        move || {
                            path(move || {
                                mounted()
                                    .map(|p| format!("Finder: {}", p.display()))
                                    .unwrap_or_default()
                            })
                        },
                    ))
            },
        ))
        .child(when(move || !is_unlaunched(), move || quick.clone()))
        .child(when(
            move || !is_unlaunched(),
            move || path(move || store.fs_path.get()),
        ))
        .child(when(move || !is_unlaunched(), divider_h))
        .child(when(
            move || !is_unlaunched() && store.fs_entries.with(Vec::is_empty),
            || caption("Pick a folder above to browse the session namespace."),
        ))
        .child(when(
            move || !is_unlaunched() && !store.fs_entries.with(Vec::is_empty),
            move || {
                view().flex().flex_col().gap(px(1.0)).child(each(
                    move || {
                        let fk = store.focus.get().unwrap_or_default();
                        store
                            .fs_entries
                            .get()
                            .into_iter()
                            .map(|e| (fk.clone(), e))
                            .collect::<Vec<_>>()
                    },
                    Clone::clone,
                    move |entry, _| {
                        let (_, e) = entry.get();
                        let click_path = e.path.clone();
                        let is_dir = e.is_dir;
                        let selected_path = e.path.clone();
                        list_row(
                            move || {
                                store
                                    .fs_preview
                                    .get()
                                    .is_some_and(|p| p.path == selected_path)
                            },
                            move || {
                                if is_dir {
                                    store.browse_fs(click_path.clone());
                                } else {
                                    store.preview_fs(click_path.clone());
                                }
                            },
                        )
                        .flex_row()
                        .items_center()
                        .child(body(if e.is_dir {
                            format!("{}/", e.name)
                        } else {
                            e.name
                        }))
                        .child(view().flex_1())
                        .child(caption(if is_dir {
                            "dir"
                        } else {
                            "file"
                        }))
                    },
                ))
            },
        ))
        .child(when(
            move || store.fs_preview.get().is_some(),
            move || {
                view()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(divider_h())
                    .child(path(move || {
                        store
                            .fs_preview
                            .get()
                            .map(|p| {
                                if p.truncated {
                                    format!("{} (truncated 16KB)", p.path)
                                } else {
                                    p.path
                                }
                            })
                            .unwrap_or_default()
                    }))
                    .child(
                        view()
                            .flex()
                            .flex_col()
                            .p(px(8.0))
                            .rounded(px(3.0))
                            .border_1()
                            .border_color(ink::line())
                            .bg(ink::well())
                            .child(mono(move || {
                                store
                                    .fs_preview
                                    .get()
                                    .map(|p| p.content)
                                    .unwrap_or_default()
                            })),
                    )
            },
        ));

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(scroll().flex_1().min_h(px(0.0)).child(tree))
}

fn parent_ns_path(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "/" {
        return "/".into();
    }
    match trimmed.rsplit_once('/') {
        Some(("", _)) | None => "/".into(),
        Some((parent, _)) => parent.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            ("Isolated (CoW)", Some("backing: git-worktree"))
        );
        assert_eq!(isolation_from_write_mode("worktree"), IsolationBacking::Cow);
        assert_eq!(
            isolation_from_write_mode("git-worktree"),
            IsolationBacking::GitWorktree
        );
        assert_eq!(
            isolation_from_write_mode("shared_queue"),
            IsolationBacking::Shared
        );
        assert_eq!(
            isolation_from_write_mode("read-only"),
            IsolationBacking::ReadOnly
        );
    }

    #[test]
    fn grant_row_and_ns_parent_paths_normalize_cleanly() {
        assert_eq!(
            parse_grant_row("/mnt/host/notes · read_only"),
            ("/mnt/host/notes".to_string(), "RO".to_string())
        );
        assert_eq!(
            parse_grant_row("/mnt/host/repo · read_write"),
            ("/mnt/host/repo".to_string(), "RW".to_string())
        );
        assert_eq!(parent_ns_path("/agent/42/machine"), "/agent/42");
        assert_eq!(parent_ns_path("/agent"), "/");
        assert_eq!(parent_ns_path("/"), "/");
    }
}
