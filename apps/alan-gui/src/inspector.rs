//! Right drawer: `Namespace` (collapsed by default).
//! Tabs: `Overview` (live /proc, branchfs, llmfs, grants, Finder mount, terminal handoff)
//! and `Files` (live read-only `aP` tree explorer).

use nsh_core::prelude::*;

use crate::components::{
    BtnSize, Tone, body, button_sized, caption, column, divider_h, hairline, ink, list_row, mono,
    path, row, section, segment, segmented_bar, small, sunken,
};
use crate::model::{compact_secs, compact_tokens};
use crate::state::{DrawerTab, Store};
use crate::tactile;

pub fn render(store: Store) -> View {
    let tabs = row().px(px(12.0)).py(px(8.0)).child(
        segmented_bar()
            .child(segment(
                "Overview",
                move || store.drawer_tab.get() == DrawerTab::Overview,
                move || store.drawer_tab.set(DrawerTab::Overview),
            ))
            .child(segment(
                "Files",
                move || store.drawer_tab.get() == DrawerTab::Files,
                move || {
                    store.drawer_tab.set(DrawerTab::Files);
                    if store.fs_entries.with_untracked(Vec::is_empty) {
                        let p = store.fs_path.get_untracked();
                        store.browse_fs(p);
                    }
                },
            )),
    );

    let drawer = view()
        .flex()
        .flex_col()
        .w(px(320.0))
        .flex_shrink(0.0)
        .bg(ink::sidebar())
        .child(
            row()
                .h(px(54.0))
                .px(px(16.0))
                .child(section("Namespace"))
                .child(view().flex_1())
                .child(button_sized("Close", Tone::Quiet, BtnSize::Xs, move || {
                    store.xray_open.set(false)
                })),
        )
        .child(divider_h())
        .child(tabs)
        .child(divider_h())
        .child(when(
            move || store.drawer_tab.get() == DrawerTab::Overview,
            move || overview(store),
        ))
        .child(when(
            move || store.drawer_tab.get() == DrawerTab::Files,
            move || files_explorer(store),
        ));
    tactile::reveal(drawer, 20.0, 0.0, None, tactile::DRAWER_MS, false)
}

fn overview(store: Store) -> View {
    let lines = move || xray_lines(store);
    let body_view = column()
        .gap(px(0.0))
        .px(px(14.0))
        .py(px(10.0))
        .child(when(
            move || store.focused().is_none(),
            || {
                view().py(px(14.0)).child(small(
                    "Open a project or attach an instance to inspect its namespace.",
                ))
            },
        ))
        .child(when(
            move || store.focused().is_some(),
            move || {
                let mounted = move || {
                    store
                        .focus
                        .get()
                        .and_then(|k| store.mounted_paths.with(|m| m.get(&k).cloned()))
                };
                column()
                    .gap(px(4.0))
                    .py(px(10.0))
                    .child(
                        row()
                            .child(small("macOS Finder").font_weight(FontWeight::MEDIUM))
                            .child(view().flex_1())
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
                            )),
                    )
                    .child(path(move || {
                        mounted()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "read-only alan ns reify loopback NFSv3".into())
                    }))
            },
        ))
        .child(when(
            move || {
                store
                    .focused()
                    .is_some_and(|i| !i.snap.processes.is_empty())
            },
            move || {
                column().gap(px(4.0)).child(divider_h()).child(
                    column()
                        .gap(px(4.0))
                        .py(px(10.0))
                        .child(small("Process tree (/proc)").font_weight(FontWeight::MEDIUM))
                        .child(each(
                            move || {
                                store
                                    .focused()
                                    .map(|i| {
                                        let fk = i.key().to_string();
                                        i.snap
                                            .processes
                                            .into_iter()
                                            .map(|p| (fk.clone(), p))
                                            .collect::<Vec<_>>()
                                    })
                                    .unwrap_or_default()
                            },
                            Clone::clone,
                            move |proc_item, _| {
                                let (_, p) = proc_item.get();
                                let p_agent = p.agent_path.clone();
                                let p_check = p.agent_path.clone();
                                list_row(
                                    move || {
                                        store.focused().is_some_and(|i| i.agent_path() == p_check)
                                    },
                                    move || {
                                        if let Some(key) = store.focus.get_untracked() {
                                            store.focus_agent(&key, p_agent.clone());
                                        }
                                    },
                                )
                                .flex_row()
                                .items_center()
                                .child(mono(format!("#{} {}", p.pid, p.title)))
                                .child(view().flex_1())
                                .child(caption(p.status))
                            },
                        )),
                )
            },
        ))
        .child(each(
            lines,
            |(title, _, _): &(String, String, String)| title.clone(),
            move |line, _| {
                column().gap(px(0.0)).child(hairline()).child(
                    column()
                        .py(px(10.0))
                        .gap(px(3.0))
                        .child(
                            row()
                                .child(small(move || line.get().0).font_weight(FontWeight::MEDIUM))
                                .child(view().flex_1())
                                .child(when(
                                    move || line.get().0 == "Terminal handoff",
                                    move || {
                                        button_sized("Copy", Tone::Plain, BtnSize::Xs, move || {
                                            store.copy_attach()
                                        })
                                    },
                                )),
                        )
                        .child(mono(move || line.get().1))
                        .child(path(move || line.get().2)),
                )
            },
        ));
    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(scroll().flex_1().min_h(px(0.0)).child(body_view))
}

fn files_explorer(store: Store) -> View {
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
            let parent = parent_ns_path(&cur);
            store.browse_fs(parent);
        }));

    let tree = column()
        .gap(px(10.0))
        .p(px(14.0))
        .child(quick)
        .child(path(move || store.fs_path.get()))
        .child(divider_h())
        .child(when(
            move || store.fs_entries.with(Vec::is_empty),
            || {
                view()
                    .py(px(10.0))
                    .child(small("Click a root above to browse the live aP tree."))
            },
        ))
        .child(when(
            move || !store.fs_entries.with(Vec::is_empty),
            move || {
                column().gap(px(1.0)).child(each(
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
                column()
                    .gap(px(8.0))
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
                        column()
                            .p(px(10.0))
                            .rounded(px(8.0))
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

/// (title, value, namespace source) rows for the focused instance.
fn xray_lines(store: Store) -> Vec<(String, String, String)> {
    let Some(i) = store.focused() else {
        return Vec::new();
    };
    let agent = if i.snap.agent.is_empty() {
        i.agent_path()
    } else {
        i.snap.agent.clone()
    };
    let mut rows = vec![
        (
            "Agent Process".into(),
            format!("{agent} · {}", i.snap.activity.label()),
            format!("{agent}/machine/ui/activity"),
        ),
        (
            "Queue".into(),
            format!(
                "{} queued{}{}",
                i.snap.queue_pending,
                if i.snap.queue_paused {
                    " · paused"
                } else {
                    ""
                },
                if i.snap.housekeeping {
                    " · updating memory"
                } else {
                    ""
                }
            ),
            format!("{agent}/machine/ui/queue"),
        ),
    ];
    if !i.snap.branches.is_empty() {
        let names = i
            .snap
            .branches
            .iter()
            .map(|b| format!("{} ({})", b.name, b.status))
            .collect::<Vec<_>>()
            .join("\n");
        rows.push(("CoW Branches".into(), names, "/mnt/branch/branches".into()));
    }
    if !i.snap.llm_summary.is_empty() {
        rows.push((
            "LLM & Quotas".into(),
            i.snap.llm_summary.join("\n"),
            "/mnt/llm".into(),
        ));
    }
    if let Some(u) = &i.snap.usage {
        let pct = (u.context_tokens * 100)
            .checked_div(u.context_window)
            .unwrap_or(0);
        rows.push((
            "Context".into(),
            format!(
                "{pct}% · {}/{}",
                compact_tokens(u.context_tokens),
                compact_tokens(u.context_window)
            ),
            format!("{agent}/machine/ui/usage"),
        ));
    } else {
        rows.push((
            "Context".into(),
            "unpublished".into(),
            format!("{agent}/machine/ui/usage"),
        ));
    }
    if let Some(b) = &i.snap.budget {
        rows.push((
            "Task budget (caps)".into(),
            format!(
                "{}/{} · {}/{} tools · {}/{} calls",
                compact_secs(b.elapsed_secs),
                compact_secs(b.max_secs),
                b.tool_calls,
                b.max_tool_calls,
                b.model_calls,
                b.max_model_calls
            ),
            format!("{agent}/machine/ui/budget"),
        ));
    }
    rows.push((
        "Pending requests".into(),
        i.snap.requests.len().to_string(),
        format!("{agent}/requests"),
    ));
    rows.push((
        "Actions".into(),
        format!(
            "{} recent · {} running",
            i.snap.actions.len(),
            i.snap.actions.iter().filter(|a| a.running()).count()
        ),
        format!("{agent}/actions"),
    ));
    let grants = if i.snap.grants.is_empty() {
        "none visible".to_string()
    } else {
        i.snap.grants.join("\n")
    };
    rows.push((
        "Mounts & grants".into(),
        grants,
        "/mnt/host-mount/grants".into(),
    ));
    rows.push((
        "Terminal handoff".into(),
        i.attach_command(),
        "host.json · validated runtime dir".into(),
    ));
    rows
}
