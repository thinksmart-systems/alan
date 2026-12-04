//! Right Workbench Panel (`300px`, default open, toggleable via `⌘\` / `⌘I`).
//! Tabs: `Swarm` (Workstreams ledger + `/proc` + `branchfs` + `routefs`),
//! `Context` (Host Mounts + Workflow Inbox + Context/Budget/LLM), and
//! `Files` (live read-only `aP` namespace explorer).

use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::components::{
    BtnSize, Tone, badge, body, button_sized, caption, divider_h, hairline, ink, list_row, mono,
    path, row, section, segment, segmented_bar, small, status, sunken,
};
use crate::model::{compact_secs, compact_tokens};
use crate::state::{DrawerTab, Store};
use crate::tactile;

pub fn render(store: Store) -> View {
    let header = row()
        .h(px(36.0))
        .px(px(10.0))
        .gap(px(6.0))
        .child(
            segmented_bar()
                .child(segment(
                    "Swarm",
                    move || store.drawer_tab.get() == DrawerTab::Swarm,
                    move || store.drawer_tab.set(DrawerTab::Swarm),
                ))
                .child(segment(
                    "Context",
                    move || store.drawer_tab.get() == DrawerTab::Context,
                    move || {
                        store.drawer_tab.set(DrawerTab::Context);
                        if let Some(p) = store.focused_project() {
                            store.refresh_project_inbox(p.canonical_root_path);
                        }
                    },
                ))
                .child(segment(
                    "Files",
                    move || store.drawer_tab.get() == DrawerTab::Files,
                    move || {
                        store.drawer_tab.set(DrawerTab::Files);
                        if store.focused().is_some()
                            && store.fs_entries.with_untracked(Vec::is_empty)
                        {
                            let p = store.fs_path.get_untracked();
                            store.browse_fs(p);
                        }
                    },
                )),
        )
        .child(view().flex_1())
        .child(button_sized("✕", Tone::Quiet, BtnSize::Xs, move || {
            store.xray_open.set(false)
        }));

    let panel = view()
        .flex()
        .flex_col()
        .w(px(300.0))
        .flex_shrink(0.0)
        .bg(ink::panel())
        .child(header)
        .child(divider_h())
        .child(when(
            move || store.drawer_tab.get() == DrawerTab::Swarm,
            move || swarm_tab(store),
        ))
        .child(when(
            move || store.drawer_tab.get() == DrawerTab::Context,
            move || context_tab(store),
        ))
        .child(when(
            move || store.drawer_tab.get() == DrawerTab::Files,
            move || files_tab(store),
        ));

    tactile::reveal(panel, 10.0, 0.0, None, tactile::DRAWER_MS, false)
}

fn swarm_tab(store: Store) -> View {
    let body_view = view()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .p(px(12.0))
        .child(workstreams_section(store))
        .child(processes_section(store))
        .child(branches_section(store))
        .child(routes_section(store));

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(scroll().flex_1().min_h(px(0.0)).child(body_view))
}

fn workstreams_section(store: Store) -> View {
    let ws_name = signal(String::new());
    let ws_scope = signal(String::new());
    let ws_persist = signal("persistent");
    let ws_write_mode = signal("read-only");

    let submit_ws = move || {
        let Some(p) = store.focused_project() else {
            return;
        };
        let name = ws_name.get_untracked();
        let scope = ws_scope.get_untracked();
        if name.trim().is_empty() || scope.trim().is_empty() {
            store
                .toast
                .set(Some(("Enter workstream name and scope".into(), false)));
            return;
        }
        store.create_workstream(
            p.canonical_root_path,
            name,
            scope,
            ws_persist.get_untracked().to_string(),
            ws_write_mode.get_untracked().to_string(),
        );
        ws_name.set(String::new());
        ws_scope.set(String::new());
    };

    let streams_for_project = move || {
        store
            .focused_project()
            .map(|p| {
                let pk = p.project_key.clone();
                let dir = p.canonical_root_path.clone();
                p.streams
                    .into_iter()
                    .map(|s| (pk.clone(), dir.clone(), s))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };

    view()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            row()
                .child(section("Workstreams"))
                .child(view().flex_1())
                .child(when(
                    move || store.focused_project().is_some(),
                    move || {
                        button_sized(
                            move || {
                                if store.workstream_form_open.get() {
                                    "Cancel"
                                } else {
                                    "+ New"
                                }
                            },
                            Tone::Plain,
                            BtnSize::Xs,
                            move || store.workstream_form_open.update(|open| *open = !*open),
                        )
                    },
                )),
        )
        .child(when(
            move || store.focused_project().is_none(),
            || caption("Bind or open a project to manage durable workstreams."),
        ))
        .child(when(
            move || store.workstream_form_open.get() && store.focused_project().is_some(),
            move || {
                view()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .p(px(8.0))
                    .rounded(px(3.5))
                    .border_1()
                    .border_color(ink::line_strong())
                    .bg(ink::card())
                    .child(
                        view()
                            .px(px(7.0))
                            .py(px(4.0))
                            .rounded(px(3.0))
                            .border_1()
                            .border_color(ink::line())
                            .bg(ink::well())
                            .child(
                                input()
                                    .placeholder("name (e.g. api-refactor)")
                                    .caret_color(ink::klein())
                                    .value(move || ws_name.get())
                                    .on_change(move |v: &str| ws_name.set(v.to_string())),
                            ),
                    )
                    .child(
                        view()
                            .px(px(7.0))
                            .py(px(4.0))
                            .rounded(px(3.0))
                            .border_1()
                            .border_color(ink::line())
                            .bg(ink::well())
                            .child(
                                input()
                                    .placeholder("goal or scope summary")
                                    .caret_color(ink::klein())
                                    .value(move || ws_scope.get())
                                    .on_change(move |v: &str| ws_scope.set(v.to_string()))
                                    .on_submit(move |_: &str| submit_ws()),
                            ),
                    )
                    .child(
                        segmented_bar()
                            .child(segment(
                                "Persistent",
                                move || ws_persist.get() == "persistent",
                                move || ws_persist.set("persistent"),
                            ))
                            .child(segment(
                                "One-off",
                                move || ws_persist.get() == "one-off",
                                move || ws_persist.set("one-off"),
                            )),
                    )
                    .child(
                        segmented_bar()
                            .child(segment(
                                "Read-only",
                                move || ws_write_mode.get() == "read-only",
                                move || ws_write_mode.set("read-only"),
                            ))
                            .child(segment(
                                "Shared",
                                move || ws_write_mode.get() == "shared-queue",
                                move || ws_write_mode.set("shared-queue"),
                            ))
                            .child(segment(
                                "Worktree",
                                move || ws_write_mode.get() == "worktree",
                                move || ws_write_mode.set("worktree"),
                            )),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(view().flex_1())
                            .child(button_sized(
                                "Cancel",
                                Tone::Quiet,
                                BtnSize::Xs,
                                move || store.workstream_form_open.set(false),
                            ))
                            .child(button_sized(
                                "Create",
                                Tone::Primary,
                                BtnSize::Xs,
                                submit_ws,
                            )),
                    )
            },
        ))
        .child(when(
            move || store.focused_project().is_some() && streams_for_project().is_empty(),
            || caption("No active workstreams. Click + New to create one."),
        ))
        .child(each(
            streams_for_project,
            |(pk, _, s)| {
                (
                    pk.clone(),
                    s.name.clone(),
                    s.state.clone(),
                    s.write_mode.clone(),
                )
            },
            move |entry, idx| {
                let (_, dir, s) = entry.get();
                let archive_name = s.name.clone();
                let archive_dir = dir.clone();
                let meta = s.summary_meta();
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
                            .py(px(7.0))
                            .child(
                                row()
                                    .gap(px(6.0))
                                    .child(body(s.name.clone()).font_weight(FontWeight::MEDIUM))
                                    .child(status(move || s.state.clone()))
                                    .child(view().flex_1())
                                    .child(button_sized(
                                        "Archive",
                                        Tone::Quiet,
                                        BtnSize::Xs,
                                        move || {
                                            store.archive_workstream(
                                                archive_dir.clone(),
                                                archive_name.clone(),
                                            );
                                        },
                                    )),
                            )
                            .child(caption(meta))
                            .child(small(s.scope.clone())),
                    )
            },
        ))
}

fn processes_section(store: Store) -> View {
    let procs = move || {
        store
            .focused()
            .map(|i| {
                let fk = i.key().to_string();
                let cur = i.agent_path();
                i.snap
                    .processes
                    .into_iter()
                    .map(|p| (fk.clone(), cur.clone(), p))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };

    view().child(when(
        move || store.focused().is_some(),
        move || {
            view()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(hairline())
                .child(
                    row()
                        .pt(px(6.0))
                        .child(section("Processes"))
                        .child(view().flex_1())
                        .child(path("/proc")),
                )
                .child(when(
                    move || procs().is_empty(),
                    || caption("No child processes spawned."),
                ))
                .child(each(
                    procs,
                    |(fk, cur, p)| {
                        (
                            fk.clone(),
                            cur.clone(),
                            p.agent_path.clone(),
                            p.status.clone(),
                        )
                    },
                    move |entry, idx| {
                        let (fk, cur, p) = entry.get();
                        let target = p.agent_path.clone();
                        let active = cur == p.agent_path;
                        view()
                            .flex()
                            .flex_col()
                            .gap(px(0.0))
                            .child(when(move || idx.get() > 0, hairline))
                            .child(
                                row()
                                    .gap(px(6.0))
                                    .py(px(6.0))
                                    .child(mono(format!("#{}", p.pid)))
                                    .child(small(p.title).font_weight(FontWeight::MEDIUM))
                                    .child(caption(p.isolation))
                                    .child(view().flex_1())
                                    .child(if active {
                                        caption("focused").text_color(ink::klein())
                                    } else {
                                        caption(p.status)
                                    })
                                    .child(when(
                                        move || !active,
                                        move || {
                                            let t = target.clone();
                                            let k = fk.clone();
                                            button_sized(
                                                "Open",
                                                Tone::Plain,
                                                BtnSize::Xs,
                                                move || store.focus_agent(&k, t.clone()),
                                            )
                                        },
                                    )),
                            )
                    },
                ))
        },
    ))
}

fn branches_section(store: Store) -> View {
    let items = move || {
        store
            .focused()
            .map(|i| {
                let fk = i.key().to_string();
                i.snap
                    .branches
                    .into_iter()
                    .map(|b| (fk.clone(), b))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };

    view().child(when(
        move || !items().is_empty(),
        move || {
            view()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(hairline())
                .child(
                    row()
                        .pt(px(6.0))
                        .child(section("Branches"))
                        .child(view().flex_1())
                        .child(path("/mnt/branch")),
                )
                .child(each(
                    items,
                    |(fk, b)| (fk.clone(), b.name.clone(), b.status.clone()),
                    move |entry, idx| {
                        let (_, b) = entry.get();
                        view()
                            .flex()
                            .flex_col()
                            .gap(px(0.0))
                            .child(when(move || idx.get() > 0, hairline))
                            .child(
                                row()
                                    .py(px(5.0))
                                    .child(mono(b.name))
                                    .child(view().flex_1())
                                    .child(caption(b.status)),
                            )
                    },
                ))
        },
    ))
}

fn routes_section(store: Store) -> View {
    let items = move || {
        store
            .focused()
            .map(|i| {
                let fk = i.key().to_string();
                i.snap
                    .routes
                    .into_iter()
                    .map(|r| (fk.clone(), r))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };

    view().child(when(
        move || !items().is_empty(),
        move || {
            view()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(hairline())
                .child(
                    row()
                        .pt(px(6.0))
                        .child(section("Route Log"))
                        .child(view().flex_1())
                        .child(path("/mnt/route/log")),
                )
                .child(each(
                    items,
                    |(fk, r)| (fk.clone(), r.from.clone(), r.to.clone(), r.label.clone()),
                    move |entry, idx| {
                        let (_, r) = entry.get();
                        view()
                            .flex()
                            .flex_col()
                            .gap(px(0.0))
                            .child(when(move || idx.get() > 0, hairline))
                            .child(
                                view()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.5))
                                    .py(px(5.0))
                                    .child(mono(format!("{} → {}", r.from, r.to)))
                                    .child(caption(r.label)),
                            )
                    },
                ))
        },
    ))
}

fn context_tab(store: Store) -> View {
    let body_view = view()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .p(px(12.0))
        .child(project_mounts_section(store))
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
    let mounted = move || {
        store
            .focus
            .get()
            .and_then(|k| store.mounted_paths.with(|m| m.get(&k).cloned()))
    };
    let is_managed = move || store.focused().is_some_and(|i| i.managed);

    view()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(section("Project & Mounts"))
        .child(when(
            move || store.focused_project().is_some(),
            move || {
                view()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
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
            },
        ))
        .child(when(
            move || store.focused().is_some(),
            move || {
                view()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(mono(move || {
                        let grants = store.focused().map(|i| i.snap.grants).unwrap_or_default();
                        if grants.is_empty() {
                            "no active /mnt/host grants".into()
                        } else {
                            grants.join("\n")
                        }
                    }))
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
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(button_sized(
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
                            ))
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
                row().child(button_sized(
                    "Start Project",
                    Tone::Primary,
                    BtnSize::Xs,
                    move || store.wake_selected_project(),
                ))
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
                .child(section("Workflow Inbox"))
                .child(when(
                    move || unread_count() > 0,
                    move || badge(move || unread_count().to_string()),
                ))
                .child(view().flex_1())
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
            || caption("No workflow digests recorded."),
        ))
        .child(each(
            entries,
            |(pk, e)| (pk.clone(), e.run_id.clone(), e.digested_at.clone()),
            move |entry, idx| {
                let (_, e) = entry.get();
                let is_unread = e.digested_at.is_none();
                view()
                    .flex()
                    .flex_col()
                    .gap(px(0.0))
                    .child(when(move || idx.get() > 0, hairline))
                    .child(
                        view()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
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
                            .child(caption(e.summary)),
                    )
            },
        ))
}

fn budget_llm_section(store: Store) -> View {
    let lines = move || {
        let Some(i) = store.focused() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some(u) = i.snap.usage {
            let pct = (u.context_tokens * 100)
                .checked_div(u.context_window)
                .unwrap_or(0);
            out.push((
                "Context".to_string(),
                format!(
                    "{pct}% · {} / {}",
                    compact_tokens(u.context_tokens),
                    compact_tokens(u.context_window)
                ),
            ));
        }
        if let Some(b) = &i.snap.budget {
            out.push((
                "Budget".to_string(),
                format!(
                    "{}/{} · {}/{} tools · {}/{} calls",
                    compact_secs(b.elapsed_secs),
                    compact_secs(b.max_secs),
                    b.tool_calls,
                    b.max_tool_calls,
                    b.model_calls,
                    b.max_model_calls
                ),
            ));
        }
        if !i.snap.llm_summary.is_empty() {
            out.push(("LLM (/mnt/llm)".to_string(), i.snap.llm_summary.join(" · ")));
        }
        out
    };

    view().child(when(
        move || !lines().is_empty(),
        move || {
            view()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(hairline())
                .child(view().pt(px(6.0)).child(section("Model & Budget")))
                .child(
                    view()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .p(px(9.0))
                        .rounded(px(3.0))
                        .border_1()
                        .border_color(ink::line_strong())
                        .bg(ink::oled_bg())
                        .shadow(sunken())
                        .child(each(
                            move || {
                                let fk = store.focus.get().unwrap_or_default();
                                lines()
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
                                            .font_family(crate::components::MONO)
                                            .text_size(px(9.5))
                                            .text_color(ink::oled_dim())
                                            .uppercase(),
                                    )
                                    .child(
                                        text(v)
                                            .font_family(crate::components::MONO)
                                            .text_size(px(11.0))
                                            .text_color(ink::oled_fg()),
                                    )
                            },
                        )),
                )
        },
    ))
}

fn files_tab(store: Store) -> View {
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

    let sleeping = move || store.focused().is_none();

    let tree = view()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(12.0))
        .child(when(sleeping, move || {
            view()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .py(px(8.0))
                .child(small(
                    "Project is sleeping — Start Project to inspect live aP files.",
                ))
                .child(row().child(button_sized(
                    "Start Project",
                    Tone::Primary,
                    BtnSize::Xs,
                    move || store.wake_selected_project(),
                )))
        }))
        .child(when(move || !sleeping(), move || quick.clone()))
        .child(when(
            move || !sleeping(),
            move || path(move || store.fs_path.get()),
        ))
        .child(when(move || !sleeping(), divider_h))
        .child(when(
            move || !sleeping() && store.fs_entries.with(Vec::is_empty),
            || caption("Select a namespace root above to browse live aP files."),
        ))
        .child(when(
            move || !sleeping() && !store.fs_entries.with(Vec::is_empty),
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
