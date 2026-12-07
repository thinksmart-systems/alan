//! Right Workbench Panel (`300px`, collapsed by default, toggleable via `⌘\` / `⌘I`).
//! Pure 2-Tab Alan9 OS X-Ray:
//! - `Mounts & Inbox` (`/mnt`): Host Mount grants + Mount Chips preview, isolation policy,
//!   Memory Stores, Cron Inbox digests, and `TX-6` faders / `/mnt/llm`.
//! - `Files` (`/fs`): read-only `aP` namespace tree explorer + `Mount in Finder` (`alan ns reify`).

use nsh_core::prelude::*;
use nsh_ui_agent::{ActionOutcome, AgentItem, OffPageDescriptor};
use nsh_ui_nsh::{
    ButtonParts, ButtonPartsConfig, DisclosureParts, DisclosurePartsConfig, InputPartsConfig,
    SwitchPartsConfig, TabsParts, TabsPartsConfig, use_button_parts, use_disclosure_parts,
    use_input_parts, use_part, use_revealed_scope_unit, use_switch_parts, use_tabs_parts,
};
use serde_json::Value;

use crate::agent_bridge::{ids, record_parts_handle};
use crate::components::{
    BtnSize, MONO, Tone, badge, body, button_sized, button_sized_view, caption, card, divider_h,
    hairline, ink, list_row, mono, path, raised, row, section, segment, segment_view,
    segmented_bar, small, status, sunken,
};
use crate::model::{IsolationBacking, compact_secs, compact_tokens};
use crate::state::{DrawerTab, SettingsTab, Store};
use crate::{desk, hardware, tactile};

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
                .items(vec![
                    AgentItem::new("mnt", "Mounts & Inbox"),
                    AgentItem::new("fs", "Files"),
                ])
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

    let mut tabs_bar = segmented_bar()
        .child(if let Some(tabs) = &tab_parts {
            tabs.bind_trigger(
                segment_view("Mounts & Inbox", move || {
                    store.drawer_tab.get() == DrawerTab::Mnt
                }),
                "mnt",
                "Mounts & Inbox",
            )
        } else {
            segment(
                "Mounts & Inbox",
                move || store.drawer_tab.get() == DrawerTab::Mnt,
                move || store.open_drawer(DrawerTab::Mnt),
            )
        })
        .child(if let Some(tabs) = &tab_parts {
            tabs.bind_trigger(
                segment_view("Files", move || store.drawer_tab.get() == DrawerTab::Fs),
                "fs",
                "Files",
            )
        } else {
            segment(
                "Files",
                move || store.drawer_tab.get() == DrawerTab::Fs,
                move || store.open_drawer(DrawerTab::Fs),
            )
        });
    if let Some(tabs) = &tab_parts {
        tabs_bar = tabs.bind_list(tabs_bar);
    }

    let header = row()
        .h(px(40.0))
        .px(px(10.0))
        .gap(px(6.0))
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
        .w(px(300.0))
        .flex_shrink(0.0)
        .bg(ink::panel())
        .child(desk::panel_layer())
        .child(header)
        .child(divider_h())
        .child(when(
            move || store.drawer_tab.get() == DrawerTab::Mnt,
            move || mnt_tab(store),
        ))
        .child(when(
            move || store.drawer_tab.get() == DrawerTab::Fs,
            move || fs_tab(store),
        ));
    if let Some(open) = &open_parts {
        panel = open.bind_content(panel);
    }

    tactile::reveal(panel, 10.0, 0.0, None, tactile::DRAWER_MS, false)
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
    view()
        .px(px(5.5))
        .py(px(1.5))
        .rounded(px(4.0))
        .border_1()
        .border_color(ink::line())
        .bg(ink::well())
        .child(
            text(label)
                .font_family(MONO)
                .text_size(px(9.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink::text()),
        )
}

fn mnt_tab(store: Store) -> View {
    let body_view = view()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .p(px(12.0))
        .child(project_mounts_section(store))
        .child(memory_section(store))
        .child(inbox_section(store))
        .child(budget_llm_section(store));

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
                .child(section("Host Mounts"))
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
            || caption("Press ⌘⇧M or /mount to stage RO/RW host folders."),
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
                        || caption("No active /mnt/host-mount grants."),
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
                                        store.detach(&key);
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
                        "Root is starting… queued grants apply once ready.".to_string()
                    } else {
                        "Root is idle — submit a prompt to attach live /mnt grants.".to_string()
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
                .child(section("Memory Stores"))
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
            || caption("No memory entries loaded — Refresh or open Memory Hub."),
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
                    .shadow(sunken())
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
                .child(section("Cron Inbox"))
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
            || caption("No cron inbox digests recorded."),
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
                                        caption("unread").text_color(ink::klein())
                                    } else {
                                        caption("digested")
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

fn budget_llm_section(store: Store) -> View {
    let oled_rows = move || {
        let Some(i) = store.focused() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some(u) = i.snap.usage {
            let pct = (u.context_tokens * 100)
                .checked_div(u.context_window)
                .unwrap_or(0);
            out.push((
                "CONTEXT".to_string(),
                format!(
                    "{pct}% · {} / {}",
                    compact_tokens(u.context_tokens),
                    compact_tokens(u.context_window)
                ),
            ));
        }
        if let Some(b) = &i.snap.budget {
            out.push((
                "RUNTIME".to_string(),
                format!(
                    "{} / {}",
                    compact_secs(b.elapsed_secs),
                    compact_secs(b.max_secs)
                ),
            ));
            out.push((
                "TOOLS".to_string(),
                format!("{} / {}", b.tool_calls, b.max_tool_calls),
            ));
            out.push((
                "CALLS".to_string(),
                format!("{} / {}", b.model_calls, b.max_model_calls),
            ));
        }
        if let Some(pool) = i
            .snap
            .llm_summary
            .iter()
            .flat_map(|s| s.split(" · "))
            .find_map(|seg| seg.strip_prefix("pools: "))
        {
            out.push(("POOL".to_string(), pool.trim().to_string()));
        }
        out
    };

    let llm_rows = move || {
        let Some(i) = store.focused() else {
            return Vec::new();
        };
        i.snap
            .llm_summary
            .iter()
            .flat_map(|s| s.split(" · "))
            .filter_map(|seg| {
                let seg = seg.trim();
                if seg.is_empty() || seg.starts_with("pools: ") {
                    return None;
                }
                let (k, v) = seg.split_once(": ").unwrap_or(("summary", seg));
                Some((k.to_uppercase(), v.trim().to_string()))
            })
            .collect::<Vec<_>>()
    };

    let has_any = move || !oled_rows().is_empty() || !llm_rows().is_empty();

    let has_meters = move || {
        store
            .focused()
            .is_some_and(|i| i.snap.usage.is_some() || i.snap.budget.is_some())
    };

    let ctx_ratio = move || {
        store
            .focused()
            .and_then(|i| i.snap.usage)
            .map(|u| {
                if u.context_window == 0 {
                    0.0
                } else {
                    u.context_tokens as f32 / u.context_window as f32
                }
            })
            .unwrap_or(0.0)
    };
    let ctx_readout = move || {
        store
            .focused()
            .and_then(|i| i.snap.usage)
            .map(|u| {
                let pct = (u.context_tokens * 100)
                    .checked_div(u.context_window)
                    .unwrap_or(0);
                format!("{pct}%")
            })
            .unwrap_or_else(|| "0%".into())
    };
    let tools_ratio = move || {
        store
            .focused()
            .and_then(|i| i.snap.budget)
            .map(|b| {
                if b.max_tool_calls == 0 {
                    0.0
                } else {
                    b.tool_calls as f32 / b.max_tool_calls as f32
                }
            })
            .unwrap_or(0.0)
    };
    let tools_readout = move || {
        store
            .focused()
            .and_then(|i| i.snap.budget)
            .map(|b| format!("{}/{}", b.tool_calls, b.max_tool_calls))
            .unwrap_or_else(|| "0".into())
    };
    let calls_ratio = move || {
        store
            .focused()
            .and_then(|i| i.snap.budget)
            .map(|b| {
                if b.max_model_calls == 0 {
                    0.0
                } else {
                    b.model_calls as f32 / b.max_model_calls as f32
                }
            })
            .unwrap_or(0.0)
    };
    let calls_readout = move || {
        store
            .focused()
            .and_then(|i| i.snap.budget)
            .map(|b| format!("{}/{}", b.model_calls, b.max_model_calls))
            .unwrap_or_else(|| "0".into())
    };

    view().child(when(has_any, move || {
        view()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(hairline())
            .child(view().pt(px(6.0)).child(section("Model & Budget")))
            .child(when(has_meters, move || {
                row()
                    .justify_between()
                    .px(px(18.0))
                    .py(px(10.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(ink::line())
                    .bg(ink::card())
                    .shadow(raised())
                    .child(hardware::fader_meter("CTX", ctx_ratio, ctx_readout, true))
                    .child(hardware::fader_meter(
                        "TLS",
                        tools_ratio,
                        tools_readout,
                        false,
                    ))
                    .child(hardware::fader_meter(
                        "REQ",
                        calls_ratio,
                        calls_readout,
                        false,
                    ))
            }))
            .child(when(
                move || !oled_rows().is_empty(),
                move || {
                    view()
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .px(px(10.0))
                        .py(px(9.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(ink::line_strong())
                        .bg(ink::oled_bg())
                        .child(each(
                            move || {
                                let fk = store.focus.get().unwrap_or_default();
                                oled_rows()
                                    .into_iter()
                                    .map(|(k, v)| (fk.clone(), k, v))
                                    .collect::<Vec<_>>()
                            },
                            Clone::clone,
                            move |entry, _| {
                                let (_, k, v) = entry.get();
                                row()
                                    .gap(px(8.0))
                                    .child(
                                        text(k)
                                            .font_family(MONO)
                                            .tabular_nums()
                                            .text_size(px(9.5))
                                            .text_color(ink::oled_dim()),
                                    )
                                    .child(view().flex_1())
                                    .child(
                                        text(v)
                                            .font_family(MONO)
                                            .tabular_nums()
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(ink::oled_fg()),
                                    )
                            },
                        ))
                },
            ))
            .child(when(
                move || !llm_rows().is_empty(),
                move || {
                    view()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .pt(px(2.0))
                        .child(section("LLM (/mnt/llm)"))
                        .child(each(
                            move || {
                                let fk = store.focus.get().unwrap_or_default();
                                llm_rows()
                                    .into_iter()
                                    .map(|(k, v)| (fk.clone(), k, v))
                                    .collect::<Vec<_>>()
                            },
                            Clone::clone,
                            move |entry, _| {
                                let (_, k, v) = entry.get();
                                view()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        text(k)
                                            .font_family(MONO)
                                            .text_size(px(9.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .letter_spacing(px(0.8))
                                            .text_color(ink::faint()),
                                    )
                                    .child(
                                        text(v)
                                            .font_family(MONO)
                                            .text_size(px(10.5))
                                            .line_height(px(15.5))
                                            .text_color(ink::muted()),
                                    )
                            },
                        ))
                },
            ))
    }))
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
            || caption("Select a namespace root above to browse live aP files."),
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
                            .shadow(sunken())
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
