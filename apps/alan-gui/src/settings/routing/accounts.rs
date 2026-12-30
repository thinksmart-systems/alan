use super::*;
pub(super) fn render(store: Store) -> View {
    let editing = signal("");
    let detail = signal(None::<String>);
    let catalogs = signal(Vec::<UiProfileModelCatalog>::new());
    let status = signal(String::new());
    let billing_open = signal(false);
    let billing_draft = signal(String::new());
    let custom = CustomEndpointForm::new(store.custom_endpoint_form_open);
    column().child(dynamic(move || {
        if custom.open.get() {
            return custom_endpoint::render_card(store, custom);
        }
        if editing.get() == "jev" {
            return jev(store, editing, detail.get());
        }
        let Some(r) = store.routing.get() else {
            return column().child(small("Loading accounts…"));
        };
        let login = move |key: &'static str| {
            let mut args = vec!["login", key];
            let msg = if key == "vertex" {
                "Opens your browser and makes Vertex AI the default."
            } else {
                args.push("--no-default");
                "Opens your browser. Your model choices stay unchanged."
            };
            store.request_confirm(
                format!("Connect {}?", account_name(&format!("{key}-main"))),
                msg,
                "Open browser",
                move || {
                    let args = args.clone();
                    connect_account(store, editing, move || run_alan_sync(&args), false)
                },
            );
        };
        let mut list = column().gap(px(3.));
        if let Some(id) = detail.get()
            && let Some(a) = r.accounts.iter().find(|a| a["id"] == id)
        {
            let prefix = format!("accounts/{id}/call/");
            let mut used = ROLES
                .iter()
                .filter_map(|(key, label, _)| {
                    binding(&r.roles, key)
                        .filter(|(v, _)| v.starts_with(&prefix))
                        .map(|_| label.to_string())
                })
                .collect::<Vec<_>>();
            for p in &r.pools {
                if p["candidates"]
                    .as_array()
                    .is_some_and(|cs| cs.iter().any(|c| c["account"] == id))
                {
                    used.push(format!("Pool · {}", p["id"].as_str().unwrap_or_default()))
                }
            }
            let mut live_catalogs = catalogs.get();
            if let Some(focused_profiles) = store.with_focused(|i| {
                i.snap
                    .model_catalog
                    .as_ref()
                    .map(|c| c.profiles.clone())
                    .unwrap_or_default()
            }) {
                for p in focused_profiles {
                    if !live_catalogs.iter().any(|c| c.profile == p.profile) {
                        live_catalogs.push(p);
                    }
                }
            }
            let choices = account_models(&r, a, &live_catalogs);
            let summary = if a["provider"] == "typesafe" {
                "System 1 only"
            } else {
                "Chat and checks"
            };
            list = list
                .child(row().child(leading_icon_button(
                    include_str!("../../../assets/iconmcp/chevron-left.path"),
                    "Accounts",
                    Tone::Quiet,
                    move || {
                        status.set(String::new());
                        billing_draft.set(String::new());
                        billing_open.set(false);
                        detail.set(None)
                    },
                )))
                .child(
                    row()
                        .child(symbol(&account_name(&id)))
                        .child(display(account_name(&id))),
                )
                .child(small(id.clone()))
                .child(quota_card::render_detail_card(
                    store,
                    a,
                    billing_open,
                    billing_draft,
                ));
            let live = a["provider"].as_str() != Some("typesafe");
            let mut head = row().child(group_label("Models")).child(view().flex_1());
            if live && a["credential"] != "unset" {
                let key = id.clone();
                head = head.child(button("Refresh catalog", Tone::Quiet, move || {
                    load_catalog(key.clone(), catalogs, status)
                }));
            }
            list = list.child(head).child(when(
                move || !status.get().is_empty(),
                move || small(move || status.get()),
            ));
            let mut rows = column().gap(px(0.));
            if choices.is_empty() {
                rows = rows.child(small("No models listed."))
            }
            for choice in choices {
                let (name, _) = choice.labels();
                rows = rows
                    .child(setting_row(name, summary, use_for(store, &r, choice)))
                    .child(hairline());
            }
            list = list
                .child(scroll().max_h(px(268.)).child(rows))
                .child(group_label("Used by").mt(px(18.)))
                .child(body(if used.is_empty() {
                    "No assignments".into()
                } else {
                    used.join(" · ")
                }));
            if let Some(key) = ["chatgpt", "openrouter", "vertex"]
                .into_iter()
                .find(|key| id == format!("{key}-main"))
            {
                list = list
                    .child(row().child(button("Sign in again", Tone::Plain, move || login(key))))
            } else if a["provider"] == "typesafe" {
                list = list.child(row().child(button(
                    if a["credential"] == "unset" {
                        "Add API key"
                    } else {
                        "Replace key"
                    },
                    Tone::Plain,
                    move || editing.set("jev"),
                )))
            }
            return list;
        }
        let add = editing.get() == "add";
        list = list
            .child(
                row()
                    .child(display(if add { "Connect account" } else { "Accounts" }))
                    .child(view().flex_1())
                    .child(if add {
                        button("Back", Tone::Quiet, move || editing.set(""))
                    } else {
                        leading_icon_button(
                            include_str!("../../../assets/iconmcp/plus.path"),
                            "Connect",
                            Tone::Primary,
                            move || editing.set("add"),
                        )
                    }),
            )
            .child(small("Connect an account to make its models available."));
        if !add {
            list = list
                .child(group_label("Your accounts").mt(px(16.)))
                .child(hairline());
            let now_unix = chrono::Utc::now().timestamp();
            for a in &r.accounts {
                let Some(id) = a["id"].as_str() else { continue };
                let title = account_name(id);
                let card = crate::model::QuotaCardModel::from_account_json(a, now_unix);
                let unset = a["credential"] == "unset";
                let plan_badge = card.plan;
                let desc = if unset {
                    "Sign-in needed".to_string()
                } else if let Some(brief) = card.brief.clone() {
                    match &plan_badge {
                        Some(plan) => brief
                            .strip_prefix(&format!("{plan} · "))
                            .map(str::to_string)
                            .unwrap_or_else(|| {
                                if brief == *plan {
                                    "Connected".to_string()
                                } else {
                                    brief
                                }
                            }),
                        None => brief,
                    }
                } else if a["provider"] == "typesafe" {
                    "System 1 only".to_string()
                } else {
                    "Connected".to_string()
                };
                let desc_tone = if unset {
                    crate::model::QuotaTone::Neutral
                } else {
                    card.tone
                };
                let cooling = card.cooldown_text;
                let freshness = card.short_freshness;
                let is_default = a["is_default"] == true;
                let key = id.to_owned();
                let mut title_line = row()
                    .gap(px(6.0))
                    .child(body(title.clone()).font_weight(FontWeight::MEDIUM));
                if let Some(plan) = plan_badge {
                    title_line = title_line.child(tag(plan));
                }
                if is_default {
                    title_line = title_line.child(tag("Default"));
                }
                match desc_tone {
                    crate::model::QuotaTone::Warn => {
                        title_line = title_line.child(status_dot(6.0, ink::wait));
                    }
                    crate::model::QuotaTone::Alert => {
                        title_line = title_line.child(status_dot(6.0, ink::danger));
                    }
                    crate::model::QuotaTone::Neutral => {}
                }
                let mut row_view = row()
                    .py(px(8.))
                    .px(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(ink::hover()))
                    .child(symbol(&title))
                    .child(
                        column()
                            .gap(px(1.))
                            .flex_1()
                            .min_w(px(0.))
                            .child(title_line)
                            .child(
                                small(desc)
                                    .text_color(quota_card::tone_muted_fg(desc_tone))
                                    .truncate(),
                            )
                            .child(when(
                                {
                                    let has_cd = cooling.is_some();
                                    move || has_cd
                                },
                                {
                                    let cd = cooling.unwrap_or_default();
                                    move || caption(cd.clone()).text_color(ink::wait)
                                },
                            )),
                    );
                if let Some(fresh) = freshness {
                    row_view = row_view.child(caption(fresh));
                }
                list = list
                    .child(
                        row_view
                            .child(symbol_sized(
                                include_str!("../../../assets/iconmcp/chevron-right.path"),
                                14.,
                                ink::muted,
                            ))
                            .on_press(move || {
                                billing_draft.set(String::new());
                                billing_open.set(false);
                                detail.set(Some(key.clone()))
                            }),
                    )
                    .child(hairline());
            }
        }
        list = list
            .child(group_label("Available to connect").mt(px(15.)))
            .child(hairline());
        for key in ["typesafe", "chatgpt", "openrouter", "vertex"] {
            let id = format!("{key}-main");
            if !add
                && r.accounts
                    .iter()
                    .any(|a| a["id"] == id && a["credential"] != "unset")
            {
                continue;
            }
            let jev = key == "typesafe";
            list = list
                .child(setting_row(
                    account_name(&id),
                    if jev {
                        "System 1 only"
                    } else {
                        "Opens your browser"
                    },
                    button(
                        if jev { "Add API key" } else { "Sign in" },
                        Tone::Quiet,
                        move || if jev { editing.set("jev") } else { login(key) },
                    ),
                ))
                .child(hairline());
        }
        list.child(
            row()
                .child(button("Add custom endpoint", Tone::Quiet, move || {
                    custom.toggle()
                }))
                .child(view().flex_1())
                .child(when(
                    move || {
                        store.quota_refresh.swr_in_flight.get()
                            && !store.quota_refresh.refreshing.get()
                    },
                    || caption("Updating quotas…"),
                ))
                .child(leading_icon_button(
                    include_str!("../../../assets/iconmcp/refresh.path"),
                    move || {
                        if store.quota_refresh.refreshing.get() {
                            "Refreshing…"
                        } else {
                            "Refresh"
                        }
                    },
                    Tone::Quiet,
                    move || store.force_refresh_quotas(None),
                )),
        )
    }))
}
