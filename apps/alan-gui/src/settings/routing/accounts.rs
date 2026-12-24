use super::*;
pub(super) fn render(store: Store) -> View {
    let editing = signal("");
    let detail = signal(None::<String>);
    let catalogs = signal(Vec::<UiProfileModelCatalog>::new());
    let status = signal(String::new());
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
                        detail.set(None)
                    },
                )))
                .child(
                    row()
                        .child(symbol(&account_name(&id)))
                        .child(display(account_name(&id))),
                )
                .child(small(id.clone()))
                .child(hairline().mt(px(12.)));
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
                let mut desc = String::from(if a["credential"] == "unset" {
                    "Sign-in needed"
                } else if a["provider"] == "typesafe" {
                    "System 1 only"
                } else {
                    "Connected"
                });
                if let Some(quota) = crate::model::format_quota_brief(&a["quota"]) {
                    desc.push_str(" · ");
                    desc.push_str(&quota);
                }
                let cooling = crate::model::format_cooldown_brief(&a["cooldown"], now_unix);
                let key = id.to_owned();
                list = list
                    .child(
                        row()
                            .py(px(8.))
                            .px(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(ink::hover()))
                            .child(symbol(&title))
                            .child(
                                column()
                                    .gap(px(0.))
                                    .flex_1()
                                    .min_w(px(0.))
                                    .child(body(title).font_weight(FontWeight::MEDIUM))
                                    .child(small(desc).truncate())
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
                            )
                            .child(symbol_sized(
                                include_str!("../../../assets/iconmcp/chevron-right.path"),
                                14.,
                                ink::muted,
                            ))
                            .on_press(move || detail.set(Some(key.clone()))),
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
                .child(button("Refresh", Tone::Quiet, move || {
                    store.refresh_routing()
                })),
        )
    }))
}
