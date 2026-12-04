//! Left navigation rail (`216px` cool brushed platinum): `⌘K` search,
//! conditional `Needs you`, persistent bound `Projects` + Workstreams + `/proc`
//! Processes, and quiet `Terminals` & `Settings & Extensions` links.

use nsh_core::TransformKind;
use nsh_core::prelude::*;

use crate::avatar::{self, AvatarRole};
use crate::cli_bridge::ProjectRecordDto;
use crate::components::{
    BtnSize, MONO, Tone, badge, body, button_sized, caption, column, divider_h_inset, hairline,
    indicator_accent, ink, kbd, list_row, path, row, section, small, status, sunken,
};
use crate::discovery::Candidate;
use crate::state::{Instance, Store, preview};
use crate::tactile::{CONTINUITY_EASE, Click, play};
use crate::{desk, hardware};

pub fn render(store: Store) -> View {
    let body_scroll = column()
        .gap(px(12.0))
        .pb(px(8.0))
        .child(needs_you(store))
        .child(projects_section(store))
        .child(unbound_sessions(store));

    column()
        .relative()
        .overflow_hidden()
        .w(px(220.0))
        .flex_shrink(0.0)
        .gap(px(10.0))
        .px(px(8.0))
        .pt(px(10.0))
        .pb(px(8.0))
        .bg(ink::sidebar())
        .child(desk::panel_layer())
        .child(
            view()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .px(px(8.0))
                .h(px(28.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(ink::line())
                .bg(ink::well())
                .shadow(sunken())
                .cursor_pointer()
                .hover(|s| s.border_color(ink::line_strong()))
                .on_press(move || store.palette_open.update(|open| *open = !*open))
                .child(caption("Jump or command…"))
                .child(view().flex_1())
                .child(kbd("⌘K")),
        )
        .child(
            view()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .child(scroll().flex_1().min_h(px(0.0)).child(body_scroll)),
        )
        .child(divider_h_inset())
        .child(available(store))
        .child(acoustic_bay(store))
        .child(settings_trigger(store))
}

fn acoustic_bay(store: Store) -> View {
    row()
        .px(px(6.0))
        .py(px(2.0))
        .gap(px(6.0))
        .child(hardware::speaker_grille(10, 2, 4.5, 0.95, move || {
            play(Click::Confirm);
        }))
        .child(view().flex_1())
        .child(button_sized(
            move || {
                if store.sound_enabled.get() {
                    "Sound"
                } else {
                    "Muted"
                }
            },
            Tone::Quiet,
            BtnSize::Xs,
            move || store.toggle_sound(),
        ))
}

fn settings_trigger(store: Store) -> View {
    view().child(
        list_row(|| false, move || store.open_settings())
            .flex_row()
            .items_center()
            .child(small("Settings & Extensions"))
            .child(view().flex_1())
            .child(kbd("⌘,")),
    )
}

fn needs_you(store: Store) -> View {
    view().child(when(
        move || !store.attention().is_empty(),
        move || {
            column()
                .gap(px(3.0))
                .child(
                    row()
                        .px(px(6.0))
                        .child(section("Needs you"))
                        .child(badge(move || store.attention().len().to_string())),
                )
                .child(each(
                    move || store.attention(),
                    Clone::clone,
                    move |a, _| {
                        let a = a.get();
                        let key = a.key.clone();
                        list_row(|| false, move || store.select_instance(&key))
                            .bg(ink::klein_wash())
                            .child(
                                small(preview(&a.request.title, 26))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(ink::klein()),
                            )
                            .child(caption(a.instance_label.clone()))
                    },
                ))
        },
    ))
}

fn projects_section(store: Store) -> View {
    column()
        .gap(px(3.0))
        .child(
            row()
                .px(px(6.0))
                .child(section("Project Rack"))
                .child(view().flex_1())
                .child(button_sized("+", Tone::Quiet, BtnSize::Xs, move || {
                    store.pick_project()
                })),
        )
        .child(when(
            move || store.projects.with(Vec::is_empty) && store.instances.with(Vec::is_empty),
            || {
                view()
                    .px(px(6.0))
                    .py(px(4.0))
                    .child(caption("Bind or open a project folder."))
            },
        ))
        .child(each(
            move || store.projects.get(),
            |p: &ProjectRecordDto| p.project_key.clone(),
            move |item, index| project_row(store, item, index),
        ))
}

fn project_is_active(store: Store, pk: &str) -> bool {
    if let Some(inst) = store.focused() {
        return store.projects.with(|ps| {
            ps.iter().find(|p| p.project_key == pk).is_some_and(|p| {
                inst.project_dir
                    .as_deref()
                    .is_some_and(|d| crate::state::same_dir(&p.canonical_root_path, d))
            })
        });
    }
    store.selected_project.get().as_deref() == Some(pk)
}

fn project_row(store: Store, item: ReadSignal<ProjectRecordDto>, index: ReadSignal<usize>) -> View {
    let project_key = item.get().project_key.clone();
    let select_pk = project_key.clone();
    let active_pk = project_key.clone();
    let border_pk = project_key.clone();
    let bar_pk = project_key.clone();
    let tree_pk = project_key.clone();
    let tree_open_pk = project_key.clone();

    let initial_selected = project_is_active(store, &bar_pk);
    let bar_progress = animated_value(if initial_selected { 1.0 } else { 0.0 });
    let bar_scale = bar_progress.interpolate(&[0.0, 1.0], &[0.55, 1.0]);
    effect(move || {
        let active = project_is_active(store, &bar_pk);
        let target = if active { 1.0 } else { 0.0 };
        let ms = if reduce_motion() { 0.0 } else { 130.0 };
        drop(bar_progress.timing(target, ms, CONTINUITY_EASE));
    });

    let indicator = view()
        .w(px(2.0))
        .h(px(34.0))
        .rounded(px(1.0))
        .bg(indicator_accent())
        .bind_opacity(&bar_progress)
        .bind_transform(TransformKind::Scale, &bar_scale);

    let sub_count = move || {
        let p = item.get();
        let inst_procs = store
            .instance_for_project(&p)
            .map(|i| i.snap.processes.len())
            .unwrap_or(0);
        p.streams.len() + inst_procs
    };

    let root_seed = format!("root:{project_key}");
    let bay_slots = move || {
        let p = item.get();
        if let Some(inst) = store.instance_for_project(&p) {
            let children: Vec<(String, String)> = inst
                .snap
                .processes
                .iter()
                .filter(|pr| pr.agent_path != inst.snap.root_agent)
                .take(4)
                .map(|pr| (pr.agent_path.clone(), pr.status.clone()))
                .collect();
            if !children.is_empty() {
                return children;
            }
        }
        p.streams
            .iter()
            .take(4)
            .map(|s| (s.name.clone(), s.state.clone()))
            .collect()
    };
    let bay_extra = move || {
        let p = item.get();
        let total = if let Some(inst) = store.instance_for_project(&p) {
            let n = inst
                .snap
                .processes
                .iter()
                .filter(|pr| pr.agent_path != inst.snap.root_agent)
                .count();
            if n > 0 { n } else { p.streams.len() }
        } else {
            p.streams.len()
        };
        total.saturating_sub(4)
    };

    column()
        .gap(px(1.5))
        .child(
            list_row(|| false, move || store.select_project(&select_pk))
                .rounded(px(6.0))
                .border_1()
                .border_color(move || {
                    if project_is_active(store, &border_pk) {
                        ink::line()
                    } else {
                        ink::clear()
                    }
                })
                .bg(move || {
                    if project_is_active(store, &active_pk) {
                        ink::card()
                    } else {
                        ink::clear()
                    }
                })
                .child(
                    row().gap(px(6.0)).items_center().child(indicator).child(
                        column()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(px(3.5))
                            .child(
                                row()
                                    .gap(px(4.0))
                                    .child(
                                        body(move || item.get().display_name())
                                            .font_weight(FontWeight::MEDIUM),
                                    )
                                    .child(when(
                                        move || item.get().unread_inbox_count > 0,
                                        move || {
                                            badge(move || item.get().unread_inbox_count.to_string())
                                        },
                                    ))
                                    .child(view().flex_1())
                                    .child(
                                        text(move || {
                                            let n = index.get() + 1;
                                            if n <= 99 {
                                                format!("{n:02}")
                                            } else {
                                                String::new()
                                            }
                                        })
                                        .font_family(MONO)
                                        .tabular_nums()
                                        .text_size(px(10.0))
                                        .text_color(ink::faint()),
                                    ),
                            )
                            .child(
                                row()
                                    .gap(px(4.0))
                                    .child(status(move || {
                                        let p = item.get();
                                        if let Some(inst) = store.instance_for_project(&p) {
                                            inst.state_text()
                                        } else if p.counts.paused_error > 0 {
                                            "paused_error".into()
                                        } else {
                                            "sleeping".into()
                                        }
                                    }))
                                    .child(view().flex_1())
                                    .child(when(
                                        move || sub_count() > 0,
                                        move || {
                                            let toggle_key = tree_pk.clone();
                                            let open_key = tree_pk.clone();
                                            view()
                                                .px(px(4.0))
                                                .py(px(1.0))
                                                .rounded(px(4.0))
                                                .cursor_pointer()
                                                .hover(|s| s.bg(ink::hover()))
                                                .on_press(move || {
                                                    play(Click::Toggle);
                                                    store.toggle_project_tree(&toggle_key);
                                                })
                                                .child(
                                                    text(move || {
                                                        let glyph = if store
                                                            .expanded_projects
                                                            .with(|s| s.contains(&open_key))
                                                        {
                                                            "▾"
                                                        } else {
                                                            "▸"
                                                        };
                                                        format!("{glyph} {}", sub_count())
                                                    })
                                                    .font_family(MONO)
                                                    .tabular_nums()
                                                    .text_size(px(10.0))
                                                    .text_color(ink::faint()),
                                                )
                                        },
                                    )),
                            )
                            .child(
                                row()
                                    .pt(px(2.0))
                                    .gap(px(4.0))
                                    .child(avatar::agent_avatar(
                                        root_seed,
                                        AvatarRole::Root,
                                        move || {
                                            let p = item.get();
                                            if let Some(inst) = store.instance_for_project(&p) {
                                                inst.state_text()
                                            } else if p.counts.paused_error > 0 {
                                                "paused_error".into()
                                            } else {
                                                "sleeping".into()
                                            }
                                        },
                                        17.0,
                                    ))
                                    .child(when(
                                        move || !bay_slots().is_empty(),
                                        || {
                                            text("›")
                                                .font_family(MONO)
                                                .text_size(px(10.0))
                                                .text_color(ink::faint())
                                        },
                                    ))
                                    .child(each(
                                        bay_slots,
                                        |(seed, _)| seed.clone(),
                                        move |slot, _| {
                                            let (s, _) = slot.get();
                                            let s_state = s.clone();
                                            avatar::agent_avatar(
                                                s,
                                                AvatarRole::Worker,
                                                move || {
                                                    bay_slots()
                                                        .into_iter()
                                                        .find(|(k, _)| k == &s_state)
                                                        .map(|(_, st)| st)
                                                        .unwrap_or_else(|| "sleeping".into())
                                                },
                                                17.0,
                                            )
                                        },
                                    ))
                                    .child(when(
                                        move || bay_extra() > 0,
                                        move || {
                                            text(move || format!("+{}", bay_extra()))
                                                .font_family(MONO)
                                                .tabular_nums()
                                                .text_size(px(9.5))
                                                .text_color(ink::faint())
                                        },
                                    )),
                            ),
                    ),
                ),
        )
        .child(when(
            move || store.expanded_projects.with(|s| s.contains(&tree_open_pk)),
            move || {
                let p = item.get();
                let inst_opt = store.instance_for_project(&p);
                let live_key = inst_opt.as_ref().map(|i| i.key().to_string());
                let root_agent = inst_opt
                    .as_ref()
                    .map(|i| i.snap.root_agent.clone())
                    .unwrap_or_default();
                let pk_root = project_key.clone();
                let root_seed_tree = format!("root:{project_key}");

                let mut tree = column().pl(px(16.0)).gap(px(1.5));
                if let Some(ref k) = live_key {
                    let k_click = k.clone();
                    let k_check = k.clone();
                    let r_click = root_agent.clone();
                    let r_check = root_agent.clone();
                    let r_state = inst_opt
                        .as_ref()
                        .map(|i| i.state_text())
                        .unwrap_or_else(|| "idle".into());
                    tree = tree.child(
                        list_row(
                            move || {
                                store.focus.get().as_deref() == Some(k_check.as_str())
                                    && store.focused().is_some_and(|i| i.agent_path() == r_check)
                            },
                            move || store.focus_agent(&k_click, r_click.clone()),
                        )
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(avatar::agent_avatar(
                                    root_seed_tree,
                                    AvatarRole::Root,
                                    move || r_state.clone(),
                                    16.0,
                                ))
                                .child(small("Root").font_weight(FontWeight::MEDIUM))
                                .child(view().flex_1())
                                .child(caption("coordinator")),
                        ),
                    );
                } else {
                    tree = tree.child(
                        list_row(|| false, move || store.select_project(&pk_root)).child(
                            row()
                                .gap(px(6.0))
                                .child(avatar::agent_avatar(
                                    root_seed_tree,
                                    AvatarRole::Root,
                                    || "sleeping".to_string(),
                                    16.0,
                                ))
                                .child(small("Root"))
                                .child(view().flex_1())
                                .child(caption("sleeping")),
                        ),
                    );
                }

                for stream in p.streams {
                    let pk_stream = project_key.clone();
                    let s_name = stream.name.clone();
                    let s_state = stream.state.clone();
                    let s_state_av = s_state.clone();
                    let s_seed = s_name.clone();
                    let s_mode = stream.compact_mode();
                    tree = tree.child(
                        list_row(|| false, move || store.select_project(&pk_stream)).child(
                            row()
                                .gap(px(6.0))
                                .child(avatar::agent_avatar(
                                    s_seed,
                                    AvatarRole::Worker,
                                    move || s_state_av.clone(),
                                    16.0,
                                ))
                                .child(small(s_name))
                                .child(view().flex_1())
                                .child(caption(format!("{s_state} · {s_mode}"))),
                        ),
                    );
                }

                if let (Some(inst), Some(k)) = (inst_opt, live_key) {
                    for proc_item in inst
                        .snap
                        .processes
                        .into_iter()
                        .filter(|pr| pr.agent_path != root_agent)
                    {
                        let p_agent = proc_item.agent_path.clone();
                        let p_seed = p_agent.clone();
                        let p_state = proc_item.status.clone();
                        let p_check = p_agent.clone();
                        let k_click = k.clone();
                        let k_check = k.clone();
                        tree = tree.child(
                            list_row(
                                move || {
                                    store.focus.get().as_deref() == Some(k_check.as_str())
                                        && store
                                            .focused()
                                            .is_some_and(|i| i.agent_path() == p_check)
                                },
                                move || store.focus_agent(&k_click, p_agent.clone()),
                            )
                            .child(
                                row()
                                    .gap(px(6.0))
                                    .child(avatar::agent_avatar(
                                        p_seed,
                                        AvatarRole::Worker,
                                        move || p_state.clone(),
                                        16.0,
                                    ))
                                    .child(small(format!("#{}", proc_item.pid)))
                                    .child(caption(proc_item.isolation))
                                    .child(view().flex_1())
                                    .child(caption(proc_item.status)),
                            ),
                        );
                    }
                }
                tree
            },
        ))
}

fn unbound_sessions(store: Store) -> View {
    let extra = move || {
        let bound_dirs: Vec<_> = store
            .projects
            .with(|list| list.iter().map(|p| p.canonical_root_path.clone()).collect());
        store.instances.with(|list| {
            list.iter()
                .filter(|inst| {
                    !inst.project_dir.as_deref().is_some_and(|dir| {
                        bound_dirs.iter().any(|b| crate::state::same_dir(b, dir))
                    })
                })
                .cloned()
                .collect::<Vec<_>>()
        })
    };

    view().child(when(
        move || !extra().is_empty(),
        move || {
            column()
                .gap(px(3.0))
                .child(hairline())
                .child(view().px(px(6.0)).pt(px(4.0)).child(section("Attached")))
                .child(each(
                    extra,
                    |i: &Instance| i.key().to_string(),
                    move |item, _| {
                        let key = item.get().key().to_string();
                        let active_key = key.clone();
                        let border_key = key.clone();
                        let bar_key = key.clone();
                        let select_key = key.clone();
                        let tree_key = key.clone();
                        let tree_open_key = key.clone();
                        column()
                            .gap(px(1.5))
                            .child(
                                list_row(|| false, move || store.select_instance(&select_key))
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_color(move || {
                                        if store.focus.get().as_deref() == Some(border_key.as_str()) {
                                            ink::line()
                                        } else {
                                            ink::clear()
                                        }
                                    })
                                    .bg(move || {
                                        if store.focus.get().as_deref() == Some(active_key.as_str()) {
                                            ink::card()
                                        } else {
                                            ink::clear()
                                        }
                                    })
                                    .child(
                                        row()
                                            .gap(px(6.0))
                                            .items_center()
                                            .child(
                                                view()
                                                    .w(px(2.0))
                                                    .h(px(20.0))
                                                    .rounded(px(1.0))
                                                    .bg(move || {
                                                        if store.focus.get().as_deref()
                                                            == Some(bar_key.as_str())
                                                        {
                                                            indicator_accent()
                                                        } else {
                                                            ink::clear()
                                                        }
                                                    }),
                                            )
                                            .child(
                                                column()
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .gap(px(3.0))
                                                    .child(
                                                        row()
                                                            .gap(px(6.0))
                                                            .child(avatar::agent_avatar(
                                                                format!("root:{}", key),
                                                                AvatarRole::Root,
                                                                move || item.get().state_text(),
                                                                17.0,
                                                            ))
                                                            .child(
                                                                body(move || item.get().label())
                                                                    .font_weight(
                                                                        FontWeight::MEDIUM,
                                                                    ),
                                                            )
                                                            .child(view().flex_1())
                                                            .child(when(
                                                                move || {
                                                                    !item
                                                                        .get()
                                                                        .snap
                                                                        .processes
                                                                        .is_empty()
                                                                },
                                                                move || {
                                                                    let tk = tree_key.clone();
                                                                    let ok = tree_key.clone();
                                                                    view()
                                                                        .px(px(4.0))
                                                                        .py(px(1.0))
                                                                        .rounded(px(4.0))
                                                                        .cursor_pointer()
                                                                        .hover(|s| s.bg(ink::hover()))
                                                                        .on_press(move || {
                                                                            play(Click::Toggle);
                                                                            store.toggle_project_tree(&tk);
                                                                        })
                                                                        .child(
                                                                            text(move || {
                                                                                let n = item
                                                                                    .get()
                                                                                    .snap
                                                                                    .processes
                                                                                    .len();
                                                                                if store
                                                                                    .expanded_projects
                                                                                    .with(|s| s.contains(&ok))
                                                                                {
                                                                                    format!("▾ {n}")
                                                                                } else {
                                                                                    format!("▸ {n}")
                                                                                }
                                                                            })
                                                                            .font_family(MONO)
                                                                            .tabular_nums()
                                                                            .text_size(px(10.0))
                                                                            .text_color(ink::faint()),
                                                                        )
                                                                },
                                                            )),
                                                    )
                                                    .child(status(move || item.get().state_text())),
                                            ),
                                    ),
                            )
                            .child(when(
                                move || {
                                    store.expanded_projects.with(|s| s.contains(&tree_open_key))
                                },
                                move || {
                                    let fk = item.get().key().to_string();
                                    column().pl(px(14.0)).gap(px(1.5)).child(each(
                                        move || item.get().snap.processes,
                                        Clone::clone,
                                        move |proc_item, _| {
                                            let p = proc_item.get();
                                            let target = p.agent_path.clone();
                                            let k = fk.clone();
                                            list_row(
                                                || false,
                                                move || store.focus_agent(&k, target.clone()),
                                            )
                                            .child(
                                                row()
                                                    .gap(px(5.0))
                                                    .child(small(format!("#{}", p.pid)))
                                                    .child(caption(p.isolation))
                                                    .child(view().flex_1())
                                                    .child(caption(p.status)),
                                            )
                                        },
                                    ))
                                },
                            ))
                    },
                ))
        },
    ))
}

fn available(store: Store) -> View {
    column()
        .gap(px(3.0))
        .child(
            row()
                .px(px(6.0))
                .child(section("Terminals"))
                .child(view().flex_1())
                .child(caption(move || {
                    let n = store.candidates.with(Vec::len);
                    if n == 0 {
                        String::new()
                    } else {
                        format!("{n}")
                    }
                }))
                .child(button_sized("Scan", Tone::Quiet, BtnSize::Xs, move || {
                    store.scan();
                    store.refresh_projects();
                })),
        )
        .child(when(
            move || !store.candidates.with(Vec::is_empty),
            move || {
                each(
                    move || store.candidates.get(),
                    |c: &Candidate| c.status.boot_id.clone(),
                    move |c, _| {
                        let candidate = c.get();
                        let attach = candidate.clone();
                        list_row(|| false, move || store.attach(attach.clone()))
                            .child(
                                row()
                                    .child(small(format!("alan · {}", candidate.short_id())))
                                    .child(view().flex_1())
                                    .child(
                                        caption("Attach")
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(ink::klein()),
                                    ),
                            )
                            .child(path(format!("pid {}", candidate.status.pid)))
                    },
                )
            },
        ))
}
