use super::*;
use serde_json::json;

const STRATEGIES: [&str; 3] = ["ordered", "quota_aware", "calibrated_first"];
const TITLES: [&str; 3] = ["Ordered", "Quota aware", "Calibrated first"];
const POLICY: [&str; 3] = [
    "Try eligible routes in order.",
    "Prefer higher remaining quota when comparable.",
    "Prefer calibrated routes for decision checks.",
];
fn index(pool: &Value) -> usize {
    STRATEGIES
        .iter()
        .position(|v| pool["strategy"] == *v)
        .unwrap_or_default()
}
pub(super) fn strategy(pool: &Value) -> &'static str {
    TITLES[index(pool)]
}
pub(super) fn summary(p: &Value) -> String {
    let count = entries(p).len();
    let mut text = format!(
        "{} · {count} {}",
        strategy(p),
        if count == 1 { "route" } else { "routes" }
    );
    if p["cross_model_fallback"] == true {
        text.push_str(" · Cross-model");
    }
    text
}
fn entries(p: &Value) -> &[Value] {
    p["candidates"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}
fn reorder(draft: Signal<Value>, i: usize, offset: isize) {
    draft.update(|p| {
        if let Some(cs) = p["candidates"].as_array_mut()
            && i < cs.len()
        {
            let end = i.saturating_add_signed(offset).min(cs.len() - 1);
            let moved = cs.remove(i);
            cs.insert(end, moved);
        }
    });
}
pub(super) fn routes(p: &Value, draft: Option<Signal<Value>>) -> View {
    let mut list = column().gap(px(0.)).child(hairline());
    let cs = entries(p);
    for (i, c) in cs.iter().enumerate() {
        let a = account_name(c["account"].as_str().unwrap_or_default());
        let m = model_name(c["model"].as_str().unwrap_or_default());
        let mut line = row().h(px(52.)).px(px(3.));
        if let Some(d) = draft {
            line = line.child(
                view()
                    .cursor_pointer()
                    .p(px(3.))
                    .tooltip(crate::desktop::hint("Drag to reorder"))
                    .on_pan_end(move |e: &PanEvent| {
                        if !e.cancelled {
                            reorder(d, i, (e.translation.y.0 / 53.).round() as isize)
                        }
                    })
                    .child(symbol_sized(
                        include_str!("../../../assets/iconmcp/grip-vertical.path"),
                        14.,
                        ink::muted,
                    )),
            );
        }
        line = line
            .child(caption(format!("{:02}", i + 1)).font_family(MONO))
            .child(symbol(&m))
            .child(
                column()
                    .gap(px(0.))
                    .min_w(px(0.))
                    .flex_1()
                    .child(body(m).truncate().font_weight(FontWeight::MEDIUM))
                    .child(
                        small(if let Some(e) = c["reasoning_effort"].as_str() {
                            format!("{a} · {e}")
                        } else {
                            a
                        })
                        .truncate(),
                    ),
            );
        if let Some(d) = draft {
            for (delta, path, hint) in [
                (
                    -1,
                    include_str!("../../../assets/iconmcp/chevron-up.path"),
                    "Move up",
                ),
                (
                    1,
                    include_str!("../../../assets/iconmcp/chevron-down.path"),
                    "Move down",
                ),
                (
                    0,
                    include_str!("../../../assets/iconmcp/close.path"),
                    "Remove",
                ),
            ] {
                let disabled = (delta == -1 && i == 0) || (delta == 1 && i + 1 == cs.len());
                line = line.child(
                    view()
                        .p(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(ink::hover()))
                        .tooltip(crate::desktop::hint(hint))
                        .child(symbol_sized(
                            path,
                            14.,
                            if disabled { ink::faint } else { ink::text },
                        ))
                        .on_press(move || {
                            if delta == 0 {
                                d.update(|p| {
                                    if let Some(cs) = p["candidates"].as_array_mut()
                                        && i < cs.len()
                                    {
                                        cs.remove(i);
                                    }
                                })
                            } else if !disabled {
                                reorder(d, i, delta)
                            }
                        }),
                );
            }
        }
        list = list.child(line).child(hairline())
    }
    list
}

fn menu(items: &'static [&'static str], value: Signal<usize>, field: bool) -> View {
    let anchor = element_ref();
    let open = signal(false);
    let trigger = row()
        .h(px(28.))
        .px(px(8.))
        .element_ref(&anchor)
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .child(small(move || items[value.get()]).text_color(ink::text))
        .child(dropdown_chevron(true))
        .on_press(move || open.set(true));
    let (outer, trigger) = if field {
        (
            view().flex_1(),
            trigger
                .justify_between()
                .border_1()
                .border_color(ink::line_strong)
                .bg(ink::card),
        )
    } else {
        (view(), trigger)
    };
    outer.child(trigger).child(when(
        move || open.get(),
        move || {
            let mut list = column()
                .gap(px(0.))
                .bg(ink::card)
                .border_1()
                .border_color(ink::line_strong)
                .shadow(floating())
                .p(px(4.))
                .w(px(188.));
            for (i, item) in items.iter().enumerate() {
                list = list.child(
                    row()
                        .h(px(30.))
                        .px(px(7.))
                        .cursor_pointer()
                        .hover(|s| s.bg(ink::hover()))
                        .child(body(*item).flex_1())
                        .child(when(
                            move || value.get() == i,
                            || {
                                symbol_sized(
                                    include_str!("../../../assets/iconmcp/check.path"),
                                    14.,
                                    ink::accent,
                                )
                            },
                        ))
                        .on_press(move || {
                            value.set(i);
                            open.set(false)
                        }),
                );
            }
            nsh_core::element::overlay()
                .anchor(&anchor)
                .placement(nsh_core::overlay::Placement::Bottom)
                .align(nsh_core::overlay::Align::End)
                .on_press_outside(move |_: &Point<Points>| open.set(false))
                .on_cancel(move || open.set(false))
                .child(list)
        },
    ))
}

fn preview(draft: Signal<Value>, cross: Signal<bool>) -> View {
    let scenario = signal(1usize);
    column()
        .gap(px(5.))
        .mt(px(12.))
        .child(
            row()
                .child(body("Route preview").font_weight(FontWeight::MEDIUM))
                .child(view().flex_1())
                .child(menu(
                    &[
                        "All available",
                        "First account limited",
                        "Stream interrupted",
                    ],
                    scenario,
                    false,
                )),
        )
        .child(dynamic(move || {
            let pool = draft.get();
            let candidates = entries(&pool);
            let mut flow = row().gap(px(12.)).justify_center().bg(ink::well).p(px(15.));
            let Some(first) = candidates.first() else {
                return flow.child(small("Add a model to preview the route."));
            };
            let hop = |c: &Value, status: &'static str, fail| {
                let name = account_name(c["account"].as_str().unwrap_or_default());
                let badge = if fail {
                    row().child(caption(status).text_color(ink::wait))
                } else {
                    row()
                        .gap(px(3.))
                        .child(symbol_sized(
                            include_str!("../../../assets/iconmcp/check.path"),
                            12.,
                            ink::run,
                        ))
                        .child(caption(status).text_color(ink::run))
                };
                column()
                    .min_w(px(0.))
                    .gap(px(2.))
                    .child(badge)
                    .child(
                        row()
                            .gap(px(6.))
                            .child(symbol(&name))
                            .child(body(name).truncate().font_weight(FontWeight::MEDIUM)),
                    )
                    .child(caption(model_name(c["model"].as_str().unwrap_or_default())).truncate())
            };
            match scenario.get() {
                0 => flow.child(hop(first, "Selected", false)),
                1 => {
                    flow = flow.child(hop(first, "Rate limited", true)).child(
                        crate::components::symbol(
                            include_str!("../../../assets/iconmcp/arrow-right.path"),
                            ink::muted,
                        ),
                    );
                    if let Some(next) = candidates.iter().skip(1).find(|c| {
                        (cross.get() || c["model"] == first["model"])
                            && c["account"] != first["account"]
                    }) {
                        flow.child(hop(next, "Fallback", false))
                    } else {
                        flow.child(small("No eligible fallback"))
                    }
                }
                _ => flow
                    .child(hop(first, "Interrupted", true))
                    .child(small("No retry after streaming starts.")),
            }
        }))
        .child(caption("Illustrative order · No requests sent"))
}

fn args(action: &str, p: &Value) -> anyhow::Result<Vec<String>> {
    let id = p["id"].as_str().unwrap_or_default();
    anyhow::ensure!(
        !id.is_empty()
            && !id.starts_with('-')
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
        "Use letters, numbers, spaces, _ or -."
    );
    let mut args = vec!["pool".into(), action.into(), id.into()];
    if action == "remove" {
        return Ok(args);
    }
    let cs = entries(p);
    anyhow::ensure!(!cs.is_empty(), "Add at least one model.");
    args.extend(["--strategy".into(), STRATEGIES[index(p)].into()]);
    for (i, c) in cs.iter().enumerate() {
        let a = c["account"].as_str().unwrap_or_default();
        let m = c["model"].as_str().unwrap_or_default();
        anyhow::ensure!(
            !cs[..i].iter().any(|v| v["account"] == a && v["model"] == m),
            "Remove duplicate routes."
        );
        anyhow::ensure!(
            p["cross_model_fallback"] == true || cs[0]["model"] == m,
            "Allow cross-model fallback to mix models."
        );
        let mut target = format!("{a}/{m}");
        if let Some(e) = c["reasoning_effort"].as_str() {
            target.push('@');
            target.push_str(e)
        }
        args.extend(["--candidate".into(), target])
    }
    if p["cross_model_fallback"] == true {
        args.push("--cross-model-fallback".into())
    } else if action == "edit" {
        args.push("--no-cross-model-fallback".into())
    }
    Ok(args)
}

fn commit(
    store: Store,
    action: &'static str,
    p: Value,
    detail: Signal<Option<String>>,
    edit: Signal<Option<Value>>,
) {
    if store.cli_busy.get_untracked() {
        return;
    }
    let args = match args(action, &p) {
        Ok(args) => args,
        Err(e) => {
            store.toast.set(Some((e.to_string(), false)));
            return;
        }
    };
    let id = args[2].clone();
    store.cli_busy.set(true);
    crate::state::spawn_detached(async move {
        let result = blocking(move || -> anyhow::Result<_> {
            run_alan_sync(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
            let overview = crate::cli_bridge::load_routing_sync()?;
            let saved = overview.pools.iter().find(|v| v["id"] == p["id"]);
            anyhow::ensure!(
                if action == "remove" {
                    saved.is_none()
                } else {
                    saved.is_some_and(|v| {
                        entries(v) == entries(&p)
                            && index(v) == index(&p)
                            && v["cross_model_fallback"] == p["cross_model_fallback"]
                    })
                },
                "pool readback differs"
            );
            Ok(overview)
        })
        .await;
        store.cli_busy.set(false);
        if let Ok(Ok(r)) = result {
            store.routing.set(Some(r));
            detail.try_set((action != "remove").then_some(id));
            edit.try_set(None);
            store.toast.set(Some((
                (if action == "remove" {
                    "Pool deleted"
                } else {
                    "Pool saved"
                })
                .into(),
                true,
            )));
        } else {
            store.toast.set(Some((
                "Pool change not confirmed. Check the name and assignments, then refresh.".into(),
                false,
            )))
        }
    });
}

fn editor(
    store: Store,
    p: Value,
    detail: Signal<Option<String>>,
    edit: Signal<Option<Value>>,
) -> View {
    let existing = p["id"].as_str().is_some_and(|v| !v.is_empty());
    let name = signal(p["id"].as_str().unwrap_or_default().to_string());
    let strategy = signal(index(&p));
    let cross = signal(p["cross_model_fallback"] == true);
    let draft = signal(p);
    let build = move || {
        let mut p = draft.get();
        p["strategy"] = STRATEGIES[strategy.get()].into();
        p["cross_model_fallback"] = cross.get().into();
        p["id"] = name.get().trim().replace(' ', "-").into();
        p
    };
    let add = chooser(
        store,
        "member",
        || None,
        row()
            .cursor_pointer()
            .gap(px(5.))
            .px(px(6.))
            .h(px(28.))
            .rounded(px(R_SM))
            .hover(|s| s.bg(ink::hover()))
            .child(symbol_sized(
                include_str!("../../../assets/iconmcp/plus.path"),
                14.,
                ink::accent,
            ))
            .child(
                body(move || {
                    if entries(&draft.get()).is_empty() {
                        "Add first model"
                    } else {
                        "Add model"
                    }
                })
                .text_color(ink::accent),
            ),
        move |choice| {
            if let Some((a, m)) = choice.target.split_once("::") {
                if draft.with_untracked(|p| {
                    entries(p)
                        .iter()
                        .any(|c| c["account"] == a && c["model"] == m)
                }) {
                    store.toast.set(Some((
                        "That model and account are already in this pool.".into(),
                        false,
                    )));
                    return;
                }
                draft.update(|p| {
                    if let Some(cs) = p["candidates"].as_array_mut() {
                        cs.push(json!({"account":a,"model":m}));
                    }
                });
            }
        },
    );
    let action = if existing { "edit" } else { "create" };
    column()
        .gap(px(7.))
        .child(
            row()
                .child(display(if existing { "Edit pool" } else { "New pool" }))
                .child(view().flex_1())
                .child(button("Cancel", Tone::Quiet, move || edit.set(None))),
        )
        .child(
            row()
                .mt(px(6.))
                .child(body("Name").w(px(78.)))
                .child(view().flex_1().child(if existing {
                    view()
                        .child(body(name.get().replace('-', " ")).truncate())
                        .h(px(28.))
                        .justify_center()
                        .px(px(8.))
                        .bg(ink::well)
                } else {
                    text_field("Daily coding", name, false)
                })),
        )
        .child(
            row()
                .child(body("Routing").w(px(78.)))
                .child(menu(&TITLES, strategy, true)),
        )
        .child(small(move || POLICY[strategy.get()]).ml(px(86.)))
        .child(
            row()
                .mt(px(6.))
                .child(body("Candidate order").font_weight(FontWeight::MEDIUM))
                .child(view().flex_1())
                .child(add),
        )
        .child(dynamic(move || routes(&draft.get(), Some(draft))))
        .child(super::custom_endpoint::checkbox_row("Allow cross-model fallback", cross).mt(px(5.)))
        .child(
            small(move || {
                if cross.get() {
                    "A retry may switch models and accounts."
                } else {
                    "Retry the same model on another account."
                }
            })
            .ml(px(22.)),
        )
        .child(preview(draft, cross))
        .child(hairline().mt(px(6.)))
        .child(
            row()
                .child(
                    small(move || {
                        if !existing && name.get().trim().is_empty() {
                            return String::new();
                        }
                        args(action, &build())
                            .err()
                            .map(|e| e.to_string())
                            .unwrap_or_default()
                    })
                    .flex_1()
                    .min_w(px(0.)),
                )
                .child(button(
                    if existing {
                        "Save changes"
                    } else {
                        "Create pool"
                    },
                    Tone::Primary,
                    move || commit(store, action, build(), detail, edit),
                )),
        )
}

pub(super) fn render(store: Store) -> View {
    let detail = signal(None::<String>);
    let edit = signal(None::<Value>);
    let create = move || {
        edit.set(Some(
            json!({"id":"","strategy":"ordered","candidates":[],"cross_model_fallback":false}),
        ))
    };
    column().child(dynamic(move || {
        if let Some(p) = edit.get() {
            return editor(store, p, detail, edit);
        }
        let Some(r) = store.routing.get() else {
            return column().child(small("Loading pools…"));
        };
        let Some(p) = r
            .pools
            .iter()
            .find(|p| p["id"].as_str() == detail.get().as_deref())
            .cloned()
        else {
            let mut list = column()
                .gap(px(4.))
                .child(row().child(display("Pools")).child(view().flex_1()).child(
                    leading_icon_button(
                        include_str!("../../../assets/iconmcp/plus.path"),
                        "New pool",
                        Tone::Primary,
                        create,
                    ),
                ))
                .child(small("Set the order Alan tries models and accounts."))
                .child(hairline().mt(px(14.)));
            for p in &r.pools {
                let id = p["id"].as_str().unwrap_or_default().to_owned();
                list = list
                    .child(
                        row()
                            .py(px(8.))
                            .cursor_pointer()
                            .hover(|s| s.bg(ink::hover()))
                            .child(symbol("Pool"))
                            .child(
                                column()
                                    .gap(px(0.))
                                    .flex_1()
                                    .child(
                                        body(id.replace('-', " ")).font_weight(FontWeight::MEDIUM),
                                    )
                                    .child(small(summary(p))),
                            )
                            .child(symbol_sized(
                                include_str!("../../../assets/iconmcp/chevron-right.path"),
                                14.,
                                ink::muted,
                            ))
                            .on_press(move || detail.set(Some(id.clone()))),
                    )
                    .child(hairline())
            }
            if r.pools.is_empty() {
                list = list
                    .child(small("No pools yet. You can also select a model directly.").mt(px(18.)))
            }
            return list;
        };
        let id = p["id"].as_str().unwrap_or_default().to_owned();
        let target = format!("pools/{id}");
        let used = ROLES
            .iter()
            .filter_map(|(role, title, _)| {
                binding(&r.roles, role)
                    .filter(|(t, _)| *t == target)
                    .map(|_| *title)
            })
            .collect::<Vec<_>>();
        let assigned = !used.is_empty();
        let copy = p.clone();
        let existing = p.clone();
        let cross = signal(p["cross_model_fallback"] == true);
        let assign = use_for(
            store,
            &r,
            Selection {
                target: target.clone(),
                effort: None,
            },
        );
        let page = column()
            .gap(px(7.))
            .child(
                row()
                    .child(leading_icon_button(
                        include_str!("../../../assets/iconmcp/chevron-left.path"),
                        "All pools",
                        Tone::Quiet,
                        move || detail.set(None),
                    ))
                    .child(view().flex_1())
                    .child(leading_icon_button(
                        include_str!("../../../assets/iconmcp/plus.path"),
                        "New pool",
                        Tone::Quiet,
                        create,
                    )),
            )
            .child(
                row()
                    .child(symbol("Pool"))
                    .child(display(id.replace('-', " ")).truncate().flex_1())
                    .child(button("Edit", Tone::Plain, move || {
                        edit.set(Some(existing.clone()))
                    })),
            )
            .child(
                small(format!(
                    "{} · {}",
                    strategy(&p),
                    if cross.get() {
                        "Cross-model fallback"
                    } else {
                        "Same model only"
                    }
                ))
                .ml(px(25.)),
            )
            .child(
                body("Candidates")
                    .font_weight(FontWeight::MEDIUM)
                    .mt(px(14.)),
            )
            .child(routes(&p, None))
            .child(preview(signal(p.clone()), cross))
            .child(
                row()
                    .mt(px(12.))
                    .child(body("Used by").font_weight(FontWeight::MEDIUM))
                    .child(view().flex_1())
                    .child(assign),
            )
            .child(hairline())
            .child(small(if assigned {
                used.join(" · ")
            } else {
                "No role assigned. Select this pool in Models or Chat.".into()
            }));
        page.child(hairline().mt(px(8.))).child(
            row()
                .child(button("Duplicate", Tone::Quiet, move || {
                    let mut copy = copy.clone();
                    copy["id"] = "".into();
                    edit.set(Some(copy))
                }))
                .child(view().flex_1())
                .child(button("Delete pool", Tone::Quiet, move || {
                    if assigned || store.desktop.uses_pool(&target) {
                        store.toast.set(Some((
                            "Switch linked roles and chats before deleting this pool.".into(),
                            false,
                        )));
                        return;
                    }
                    let p = p.clone();
                    store.request_confirm(
                        format!("Delete {id}?"),
                        "Connected accounts will not change.",
                        "Delete pool",
                        move || commit(store, "remove", p.clone(), detail, edit),
                    );
                })),
        )
    }))
}

#[test]
fn pool_writes_keep_order_effort_and_explicit_fallback() {
    let mut p = json!({"id":"daily","strategy":"ordered","candidates":[{"account":"c","model":"m","reasoning_effort":"high"},{"account":"d","model":"m"}],"cross_model_fallback":false});
    assert_eq!(
        args("edit", &p).unwrap(),
        [
            "pool",
            "edit",
            "daily",
            "--strategy",
            "ordered",
            "--candidate",
            "c/m@high",
            "--candidate",
            "d/m",
            "--no-cross-model-fallback"
        ]
    );
    p["candidates"][1]["model"] = "other".into();
    assert!(args("create", &p).is_err());
    p["cross_model_fallback"] = true.into();
    assert_eq!(
        args("create", &p).unwrap().last().unwrap(),
        "--cross-model-fallback"
    );
    p["candidates"][1] = p["candidates"][0].clone();
    assert!(args("edit", &p).is_err());
}
