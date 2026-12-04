//! Right Workbench Panel (`300px`, default open, toggleable via `⌘\` / `⌘I`).
//! Alan9 OS native views:
//! - `/proc`: live Process Bus Topology (`Root` -> child `/proc/<pid>` + `branchfs` + `routefs`)
//! - `/mnt`: Host Mounts + Workflow Inbox + `TX-6` Faders / Leica Shoulder-Screen OLED + `/mnt/llm`
//! - `/fs`: read-only `aP` namespace browser (`/`, `/proc`, `/agent`, `/mnt`)

use nsh_core::prelude::*;

use crate::avatar::{self, AvatarRole};
use crate::components::{
    BtnSize, MONO, Tone, badge, body, button_sized, caption, card, divider_h, hairline, ink,
    list_row, mono, path, row, section, segment, segmented_bar, small, status, sunken,
};
use crate::model::{compact_secs, compact_tokens};
use crate::state::{DrawerTab, Store};
use crate::{desk, hardware, tactile};

pub fn render(store: Store) -> View {
    let header = row()
        .h(px(40.0))
        .px(px(10.0))
        .gap(px(6.0))
        .child(
            segmented_bar()
                .child(segment(
                    "/proc",
                    move || store.drawer_tab.get() == DrawerTab::Proc,
                    move || store.drawer_tab.set(DrawerTab::Proc),
                ))
                .child(segment(
                    "/mnt",
                    move || store.drawer_tab.get() == DrawerTab::Mnt,
                    move || {
                        store.drawer_tab.set(DrawerTab::Mnt);
                        if let Some(p) = store.focused_project() {
                            store.refresh_project_inbox(p.canonical_root_path);
                        }
                    },
                ))
                .child(segment(
                    "/fs",
                    move || store.drawer_tab.get() == DrawerTab::Fs,
                    move || {
                        store.drawer_tab.set(DrawerTab::Fs);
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
            move || store.drawer_tab.get() == DrawerTab::Proc,
            move || proc_tab(store),
        ))
        .child(when(
            move || store.drawer_tab.get() == DrawerTab::Mnt,
            move || mnt_tab(store),
        ))
        .child(when(
            move || store.drawer_tab.get() == DrawerTab::Fs,
            move || fs_tab(store),
        ));

    tactile::reveal(panel, 10.0, 0.0, None, tactile::DRAWER_MS, false)
}

fn proc_tab(store: Store) -> View {
    let body_view = view()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .p(px(12.0))
        .child(process_topology_section(store))
        .child(branches_section(store))
        .child(routes_section(store));

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(scroll().flex_1().min_h(px(0.0)).child(body_view))
}

fn process_topology_section(store: Store) -> View {
    let has_live = move || store.focused().is_some();
    let has_project = move || store.focused_project().is_some();

    let children = move || {
        store
            .focused()
            .map(|i| {
                let fk = i.key().to_string();
                let cur = i.agent_path();
                let root = i.snap.root_agent.clone();
                i.snap
                    .processes
                    .into_iter()
                    .filter(|p| p.agent_path != root)
                    .map(|p| (fk.clone(), cur.clone(), p))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };

    view()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            row()
                .child(section("Process Tree"))
                .child(view().flex_1())
                .child(path("/proc")),
        )
        .child(when(
            move || !has_live() && !has_project(),
            || caption("Select a project or attach an alan9 host to inspect /proc."),
        ))
        .child(when(has_live, move || {
            let root_seed = store
                .focused()
                .map(|i| format!("root:{}", i.label()))
                .unwrap_or_else(|| "root".into());
            card()
                .p(px(12.0))
                .gap(px(8.0))
                .child(
                    list_row(
                        move || {
                            store
                                .focused()
                                .is_some_and(|i| i.agent_path() == i.snap.root_agent)
                        },
                        move || {
                            if let Some(i) = store.focused() {
                                let k = i.key().to_string();
                                store.focus_agent(&k, i.snap.root_agent);
                            }
                        },
                    )
                    .px(px(6.0))
                    .py(px(5.0))
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(avatar::agent_avatar(
                                root_seed,
                                AvatarRole::Root,
                                move || {
                                    store
                                        .focused()
                                        .map(|i| i.state_text())
                                        .unwrap_or_else(|| "idle".into())
                                },
                                24.0,
                            ))
                            .child(
                                view()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .gap(px(1.0))
                                    .child(body("Root").font_weight(FontWeight::MEDIUM))
                                    .child(path(move || {
                                        store
                                            .focused()
                                            .map(|i| i.snap.root_agent)
                                            .unwrap_or_else(|| "/agent/root".into())
                                    })),
                            )
                            .child(status(move || {
                                store
                                    .focused()
                                    .map(|i| i.state_text())
                                    .unwrap_or_else(|| "idle".into())
                            })),
                    ),
                )
                .child(
                    row()
                        .pl(px(17.0))
                        .gap(px(10.0))
                        .items_stretch()
                        .child(view().w(px(1.0)).bg(ink::line_strong()))
                        .child(
                            view()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w(px(0.0))
                                .gap(px(4.0))
                                .child(when(
                                    move || children().is_empty(),
                                    || {
                                        view().py(px(4.0)).child(caption(
                                            "No child /proc spawned (Root clones via /proc/clone)",
                                        ))
                                    },
                                ))
                                .child(each(
                                    children,
                                    |(fk, cur, p)| {
                                        (
                                            fk.clone(),
                                            cur.clone(),
                                            p.agent_path.clone(),
                                            p.status.clone(),
                                        )
                                    },
                                    move |entry, _| {
                                        let (fk, cur, p) = entry.get();
                                        let target = p.agent_path.clone();
                                        let seed = p.agent_path.clone();
                                        let p_state = p.status.clone();
                                        let active = cur == p.agent_path;
                                        list_row(
                                            move || active,
                                            move || store.focus_agent(&fk, target.clone()),
                                        )
                                        .px(px(6.0))
                                        .py(px(5.0))
                                        .child(
                                            row()
                                                .gap(px(7.0))
                                                .child(avatar::agent_avatar(
                                                    seed,
                                                    AvatarRole::Worker,
                                                    move || p_state.clone(),
                                                    20.0,
                                                ))
                                                .child(
                                                    view()
                                                        .flex()
                                                        .flex_col()
                                                        .flex_1()
                                                        .min_w(px(0.0))
                                                        .child(
                                                            row()
                                                                .gap(px(5.0))
                                                                .child(mono(format!("#{}", p.pid)))
                                                                .child(small(p.title).font_weight(
                                                                    FontWeight::MEDIUM,
                                                                )),
                                                        )
                                                        .child(caption(p.isolation)),
                                                )
                                                .child(if active {
                                                    caption("focused").text_color(ink::klein())
                                                } else {
                                                    caption(p.status)
                                                }),
                                        )
                                    },
                                )),
                        ),
                )
        }))
        .child(when(
            move || !has_live() && has_project(),
            move || {
                let root_seed = store
                    .focused_project()
                    .map(|p| format!("root:{}", p.project_key))
                    .unwrap_or_else(|| "root".into());
                let streams = move || {
                    store
                        .focused_project()
                        .map(|p| p.streams)
                        .unwrap_or_default()
                };
                card()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(avatar::agent_avatar(
                                root_seed,
                                AvatarRole::Root,
                                || "sleeping".into(),
                                24.0,
                            ))
                            .child(
                                view()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .gap(px(1.0))
                                    .child(body("Root").font_weight(FontWeight::MEDIUM))
                                    .child(path("/agent/root · host dormant")),
                            )
                            .child(status(|| "sleeping".into())),
                    )
                    .child(when(
                        move || !streams().is_empty(),
                        move || {
                            row()
                                .pl(px(12.0))
                                .gap(px(10.0))
                                .items_stretch()
                                .child(view().w(px(1.0)).bg(ink::line()))
                                .child(
                                    view()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .gap(px(6.0))
                                        .child(each(
                                            streams,
                                            |s| s.name.clone(),
                                            move |item, _| {
                                                let s = item.get();
                                                let av_seed = s.name.clone();
                                                let av_state = s.state.clone();
                                                let mode = s.compact_mode();
                                                row()
                                                    .gap(px(7.0))
                                                    .child(avatar::agent_avatar(
                                                        av_seed,
                                                        AvatarRole::Worker,
                                                        move || av_state.clone(),
                                                        18.0,
                                                    ))
                                                    .child(
                                                        small(s.name)
                                                            .font_weight(FontWeight::MEDIUM),
                                                    )
                                                    .child(view().flex_1())
                                                    .child(
                                                        text(mode)
                                                            .font_family(MONO)
                                                            .text_size(px(10.0))
                                                            .text_color(ink::faint()),
                                                    )
                                            },
                                        )),
                                )
                        },
                    ))
                    .child(hairline())
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(caption("Wake host to mount /proc"))
                            .child(view().flex_1())
                            .child(button_sized("Wake", Tone::Plain, BtnSize::Xs, move || {
                                store.wake_selected_project();
                            })),
                    )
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

fn mnt_tab(store: Store) -> View {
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
                    .gap(px(6.0))
                    .child(path(move || {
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
                            .pt(px(2.0))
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
                    .shadow(crate::components::raised())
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
