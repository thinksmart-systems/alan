//! A single target list for the composer, role bindings and pool membership.
use super::*;

use nsh_core::element::input;

fn targets(
    r: &RoutingOverview,
    role: &str,
    catalogs: &[UiProfileModelCatalog],
    query: &str,
) -> Vec<Selection> {
    let mut entries = Vec::new();
    let mut ids = Vec::new();
    for account in &r.accounts {
        let Some(id) = account["id"].as_str() else {
            continue;
        };
        if !eligible(account, role) {
            continue;
        }
        ids.push(id);
        entries.extend(account_models(r, account, catalogs));
    }
    if role != "member" {
        for pool in &r.pools {
            if pool_available(pool, &ids)
                && let Some(id) = pool["id"].as_str()
            {
                entries.push(Selection {
                    target: format!("pools/{id}"),
                    effort: None,
                })
            }
        }
    }
    let query = query.trim().to_lowercase();
    entries.retain(|s| {
        let (name, source) = s.labels();
        let mut text = format!("{name} {source} {}", s.target);
        if let Some(id) = s.target.strip_prefix("pools/")
            && let Some(p) = r.pools.iter().find(|p| p["id"] == id)
        {
            for c in p["candidates"].as_array().into_iter().flatten() {
                text.push_str(&format!(
                    " {} {}",
                    account_name(c["account"].as_str().unwrap_or_default()),
                    model_name(c["model"].as_str().unwrap_or_default())
                ));
            }
        }
        query
            .split_whitespace()
            .all(|q| text.to_lowercase().contains(q))
    });
    entries.sort_by_cached_key(|s| (!s.target.starts_with("pools/"), s.labels().0.to_lowercase()));
    entries
}

fn supported_efforts_for(
    choice: &Selection,
    catalogs: &[UiProfileModelCatalog],
    published: Option<&alan_agent_protocol::UiModelCatalog>,
    checked: Option<&Selection>,
) -> Vec<alan_agent_protocol::ReasoningEffort> {
    let Some((id, m)) = choice.target.split_once("::") else {
        return Vec::new();
    };
    let mut efforts = catalogs
        .iter()
        .find(|c| c.profile == id)
        .or_else(|| published?.profiles.iter().find(|c| c.profile == id))
        .and_then(|c| c.models.iter().find(|x| x.model == m))
        .map(|x| x.supported_reasoning_efforts.clone())
        .unwrap_or_default();
    if let Some(cur) = checked
        .filter(|v| v.target == choice.target)
        .and_then(|v| v.effort)
        && !efforts.contains(&cur)
    {
        efforts.push(cur);
    }
    efforts
}

pub(crate) fn chooser(
    store: Store,
    role: &'static str,
    current: impl Fn() -> Option<Selection> + Copy + 'static,
    trigger: View,
    apply: impl Fn(Selection) + Copy + 'static,
) -> View {
    let anchor = element_ref();
    let opened = signal(false);
    let chat = role == "chat";
    let owner = signal(None);
    let close = move || opened.set(false);
    let trigger = trigger.element_ref(&anchor).on_press(move || {
        owner.set(store.desktop.active_id());
        opened.set(true);
        if store.routing.with_untracked(Option::is_none) {
            store.refresh_routing()
        }
    });
    view().min_w(px(0.)).child(trigger).child(when(
        move || opened.get() && (!chat || owner.get() == store.desktop.active_id()),
        move || {
            let selected = signal(None::<Selection>);
            let published = if chat {
                store
                    .with_focused_untracked(|i| i.snap.model_catalog.clone())
                    .flatten()
            } else {
                None
            };
            let published_store = stored(published);
            let catalogs = signal(Vec::<UiProfileModelCatalog>::new());
            let query = signal(String::new());
            let cursor = signal(None::<usize>);
            let checked = signal(untracked(current));
            let status = signal(String::new());
            let manual = signal(None::<String>);
            let scope = match role {
                "chat" => "This chat only",
                "member" => "Add to pool",
                "system1" => "System 1 · Quick checks",
                "system2" => "System 2 · Second opinion",
                _ => "Default · New conversations",
            };
            let head = row()
                .px(px(12.))
                .h(px(34.))
                .gap(px(6.))
                .bg(ink::sidebar)
                .child(
                    small(scope)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ink::text),
                )
                .child(view().flex_1())
                .child(when(
                    move || chat && store.desktop.tile_model(owner.get()).is_some(),
                    move || {
                        button_sized("Reset to default", Tone::Quiet, BtnSize::Xs, move || {
                            if let Some(id) =
                                owner.get_untracked().or_else(|| store.desktop.active_id())
                            {
                                store.desktop.set_tile_model(id, None);
                            }
                            close();
                        })
                    },
                ))
                .child(
                    view()
                        .p(px(4.))
                        .cursor_pointer()
                        .on_press(close)
                        .child(symbol_sized(
                            include_str!("../../../assets/iconmcp/close.path"),
                            14.,
                            ink::muted,
                        )),
                );
            let choose = move |mut choice: Selection| {
                if role == "member" {
                    apply(choice);
                    close();
                    return;
                }
                choice.effort = checked
                    .get_untracked()
                    .filter(|s| s.target == choice.target)
                    .and_then(|s| s.effort);
                if chat {
                    let efforts = catalogs.with_untracked(|cs| {
                        published_store.with(|pub_cat| {
                            supported_efforts_for(
                                &choice,
                                cs,
                                pub_cat.as_deref(),
                                checked.get_untracked().as_ref(),
                            )
                        })
                    });
                    if efforts.is_empty() {
                        apply(choice);
                        close();
                        return;
                    }
                }
                selected.set(Some(choice))
            };
            let menu = column()
                .w(px(372.))
                .max_w(px(372.))
                .gap(px(0.))
                .rounded(px(R_MD))
                .overflow_hidden()
                .border_1()
                .border_color(ink::line_strong)
                .bg(ink::card)
                .shadow(floating())
                .child(head)
                .child(hairline())
                .child(dynamic(move || {
                    if let Some(choice) = selected.get() {
                        let (name, source) = choice.labels();
                        let mut panel = column().p(px(13.)).gap(px(12.)).child(
                            row()
                                .child(symbol(if source == "Pool" { "Pool" } else { &name }))
                                .child(
                                    body(name)
                                        .font_weight(FontWeight::MEDIUM)
                                        .flex_1()
                                        .truncate(),
                                )
                                .child(small(source)),
                        );
                        if choice.target.contains("::") {
                            let efforts = catalogs.with(|cs| {
                                published_store.with(|pub_cat| {
                                    supported_efforts_for(
                                        &choice,
                                        cs,
                                        pub_cat.as_deref(),
                                        checked.get().as_ref(),
                                    )
                                })
                            });
                            if !efforts.is_empty() || choice.effort.is_some() {
                                let mut options = row().flex_wrap().gap(px(2.));
                                for e in std::iter::once(None).chain(efforts.into_iter().map(Some))
                                {
                                    options = options.child(button_sized(
                                        e.map_or("Auto", |v| v.as_str()),
                                        if e == choice.effort {
                                            Tone::Plain
                                        } else {
                                            Tone::Quiet
                                        },
                                        BtnSize::Xs,
                                        move || {
                                            selected.update(|s| {
                                                if let Some(s) = s {
                                                    s.effort = e
                                                }
                                            })
                                        },
                                    ));
                                }
                                panel = panel.child(small("Thinking effort")).child(options)
                            }
                        } else if let Some(p) = store.routing.get().and_then(|r| {
                            r.pools
                                .into_iter()
                                .find(|p| p["id"] == choice.target.trim_start_matches("pools/"))
                        }) {
                            panel = panel
                                .child(scroll().max_h(px(160.)).child(pools::routes(&p, None)));
                        }
                        let action = match role {
                            "chat" => "Use in this chat",
                            "system1" => "Set System 1",
                            "system2" => "Set System 2",
                            _ => "Set default",
                        };
                        return panel
                            .child(small(if chat {
                                "From the next message. Your defaults stay the same."
                            } else {
                                "Open conversations keep their settings."
                            }))
                            .child(
                                row()
                                    .child(button("Back", Tone::Quiet, move || selected.set(None)))
                                    .child(view().flex_1())
                                    .child(button(action, Tone::Primary, move || {
                                        apply(choice.clone());
                                        close()
                                    })),
                            );
                    }
                    if let Some(id) = manual.get() {
                        let slug = signal(String::new());
                        return column()
                            .p(px(13.))
                            .child(body(account_name(&id)))
                            .child(text_field("Model ID from this account", slug, false))
                            .child(
                                row()
                                    .child(button("Back", Tone::Quiet, move || manual.set(None)))
                                    .child(view().flex_1())
                                    .child(button("Choose", Tone::Primary, move || {
                                        let text = slug.get_untracked();
                                        if !text.is_empty()
                                            && !text.chars().any(char::is_whitespace)
                                        {
                                            choose(Selection {
                                                target: format!("{id}::{text}"),
                                                effort: None,
                                            })
                                        }
                                    })),
                            );
                    }
                    let choices = computed(move || {
                        let mut merged = catalogs.get();
                        published_store.with(|pub_cat| {
                            if let Some(pub_cat) = pub_cat {
                                for p in &pub_cat.profiles {
                                    if !merged.iter().any(|c| c.profile == p.profile) {
                                        merged.push(p.clone());
                                    }
                                }
                            }
                        });
                        let q = query.get();
                        let limit = if q.trim().is_empty() { 40 } else { 60 };
                        store.routing.with(|r| {
                            let mut all = r
                                .as_ref()
                                .map(|r| targets(r, role, &merged, &q))
                                .unwrap_or_default();
                            let total = all.len();
                            all.truncate(limit);
                            (all, total)
                        })
                    });
                    let search = input()
                        .flex_1()
                        .min_w(px(0.))
                        .auto_focus(true)
                        .value(move || query.get())
                        .placeholder(if role == "member" {
                            "Find a model or account…"
                        } else {
                            "Find a pool, model or account…"
                        })
                        .text_size(px(13.))
                        .text_color(ink::text)
                        .placeholder_color(ink::muted())
                        .caret_color(ink::accent())
                        .on_change(move |v: &str| {
                            cursor.set(Some(0));
                            query.set(v.into())
                        })
                        .on_key_press(move |key: &str| match key {
                            "Escape" => close(),
                            "ArrowDown" => cursor.update(|v| {
                                *v = Some(
                                    v.map_or(0, |i| i + 1)
                                        .min(choices.get().0.len().saturating_sub(1)),
                                )
                            }),
                            "ArrowUp" => {
                                cursor.update(|v| *v = Some(v.unwrap_or(0).saturating_sub(1)))
                            }
                            _ => {}
                        })
                        .on_submit(move |_: &str| {
                            if let Some(i) = cursor.get_untracked()
                                && let Some(s) = choices.get().0.get(i)
                            {
                                choose(s.clone())
                            }
                        });
                    let list = dynamic(move || {
                        let mut list = column().gap(px(0.)).p(px(6.));
                        let Some(r) = store.routing.get() else {
                            return list.child(small("Loading accounts…"));
                        };
                        let mut last = "";
                        let (visible, total) = choices.get();
                        let shown = visible.len();
                        if visible.is_empty() {
                            list = list.child(small("No matching models or pools.").p(px(8.)))
                        }
                        for (idx, choice) in visible.into_iter().enumerate() {
                            let (name, mut source) = choice.labels();
                            let pool = choice.target.strip_prefix("pools/");
                            let section = if pool.is_some() { "Pools" } else { "Models" };
                            if section != last {
                                if !last.is_empty() {
                                    list = list.child(hairline().my(px(4.)))
                                }
                                last = section;
                                list = list.child(group_label(section).mx(px(9.)).my(px(5.)));
                            }
                            if let Some(id) = pool
                                && let Some(p) = r.pools.iter().find(|p| p["id"] == id)
                            {
                                source = pools::summary(p);
                            }
                            let yes = checked
                                .with(|s| s.as_ref().is_some_and(|s| s.target == choice.target));
                            let icon = symbol(if pool.is_some() { "Pool" } else { &name });
                            let item_ref = element_ref();
                            effect(move || {
                                if cursor.get() == Some(idx) {
                                    item_ref.reveal(nsh_core::RevealOptions::default())
                                }
                            });
                            let choice_click = choice.clone();
                            let mut item = row()
                                .element_ref(&item_ref)
                                .gap(px(8.))
                                .h(px(32.))
                                .px(px(8.))
                                .cursor_pointer()
                                .bg(move || {
                                    if yes || cursor.get() == Some(idx) {
                                        ink::accent_wash()
                                    } else {
                                        ink::clear()
                                    }
                                })
                                .hover(|s| s.bg(ink::hover()))
                                .on_press(move || choose(choice_click.clone()))
                                .child(icon)
                                .child(
                                    body(name)
                                        .flex_1()
                                        .min_w(px(0.))
                                        .truncate()
                                        .text_color(if yes { ink::accent } else { ink::text }),
                                )
                                .child(small(source).max_w(px(145.)).truncate());
                            let mut mark = view().w(px(14.));
                            if yes {
                                mark = mark.child(symbol_sized(
                                    include_str!("../../../assets/iconmcp/check.path"),
                                    14.,
                                    ink::accent,
                                ))
                            }
                            item = item.child(mark);
                            list = list.child(item);
                            if chat {
                                let efforts = catalogs.with(|cs| {
                                    published_store.with(|pub_cat| {
                                        supported_efforts_for(
                                            &choice,
                                            cs,
                                            pub_cat.as_deref(),
                                            checked.get().as_ref(),
                                        )
                                    })
                                });
                                if !efforts.is_empty() {
                                    let active_effort = checked
                                        .get()
                                        .filter(|s| s.target == choice.target)
                                        .and_then(|s| s.effort);
                                    let mut pills = row()
                                        .flex_wrap()
                                        .pl(px(30.))
                                        .pr(px(8.))
                                        .pb(px(6.))
                                        .gap(px(4.));
                                    for e in
                                        std::iter::once(None).chain(efforts.into_iter().map(Some))
                                    {
                                        let target = choice.target.clone();
                                        let selected_pill = yes && e == active_effort;
                                        pills = pills.child(button_sized(
                                            e.map_or("Auto", |v| v.as_str()),
                                            if selected_pill {
                                                Tone::Plain
                                            } else {
                                                Tone::Quiet
                                            },
                                            BtnSize::Xs,
                                            move || {
                                                apply(Selection {
                                                    target: target.clone(),
                                                    effort: e,
                                                });
                                                close();
                                            },
                                        ));
                                    }
                                    list = list.child(pills);
                                }
                            }
                        }
                        if total > shown {
                            list = list.child(
                                caption(format!("Showing {shown} of {total} · Type to filter"))
                                    .mx(px(9.))
                                    .my(px(4.)),
                            );
                        }
                        if r.accounts.iter().any(|a| eligible(a, "chat")) {
                            list = list
                                .child(hairline())
                                .child(group_label("More models").mx(px(9.)).my(px(5.)));
                            for a in r.accounts {
                                if a["credential"] == "unset" || a["provider"] == "typesafe" {
                                    continue;
                                }
                                let id = a["id"].as_str().unwrap_or_default().to_owned();
                                let live = matches!(
                                    a["provider"].as_str(),
                                    Some("chatgpt" | "openrouter")
                                );
                                let title = account_name(&id);
                                list = list.child(
                                    row()
                                        .px(px(9.))
                                        .h(px(30.))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(ink::hover()))
                                        .child(symbol(&title))
                                        .child(body(title).flex_1())
                                        .child(small(if live {
                                            "Load catalog"
                                        } else {
                                            "Enter model ID"
                                        }))
                                        .child(dropdown_chevron(true))
                                        .on_press(move || {
                                            if !live {
                                                manual.set(Some(id.clone()));
                                                return;
                                            }
                                            load_catalog(id.clone(), catalogs, status);
                                        }),
                                );
                            }
                        }
                        list
                    });
                    let mut footer = row().px(px(4.)).h(px(38.)).child(leading_icon_button(
                        include_str!("../../../assets/iconmcp/plus.path"),
                        "Connect account",
                        Tone::Quiet,
                        move || {
                            close();
                            store.open_settings_tab(SettingsTab::Accounts)
                        },
                    ));
                    if role != "member" {
                        footer = footer.child(view().flex_1()).child(button(
                            "Manage pools",
                            Tone::Quiet,
                            move || {
                                close();
                                store.open_settings_tab(SettingsTab::Pools)
                            },
                        ))
                    }
                    column()
                        .gap(px(0.))
                        .child(
                            row()
                                .px(px(13.))
                                .h(px(39.))
                                .child(crate::components::symbol(
                                    include_str!("../../../assets/iconmcp/search.path"),
                                    ink::muted,
                                ))
                                .child(search),
                        )
                        .child(hairline())
                        .child(scroll().max_h(px(290.)).child(list))
                        .child(when(
                            move || !status.get().is_empty(),
                            move || small(move || status.get()).mx(px(12.)),
                        ))
                        .child(hairline())
                        .child(footer)
                }));
            nsh_core::element::overlay()
                .anchor(&anchor)
                .placement(if chat {
                    nsh_core::overlay::Placement::Top
                } else {
                    nsh_core::overlay::Placement::Bottom
                })
                .align(nsh_core::overlay::Align::End)
                .offset(px(5.))
                .margin(px(8.))
                .on_press_outside(move |_: &Point<Points>| close())
                .on_cancel(close)
                .child(menu)
        },
    ))
}

#[test]
fn one_catalog_keeps_decision_accounts_out_of_chat_and_pools_out_of_members() {
    use serde_json::json;
    let r = RoutingOverview {
        accounts: vec![
            json!({"id":"j","provider":"typesafe","model":"jev"}),
            json!({"id":"chatgpt-main","model":"openai/gpt-6.3-astra"}),
            json!({"id":"offline","credential":"unset","model":"no"}),
        ],
        roles: vec![
            json!({"role":"default","target":"accounts/chatgpt-main/call/openai%2Fgpt-6.3-astra","reasoning_effort":"high"}),
        ],
        pools: vec![json!({"id":"checks","candidates":[{"account":"j","model":"jev"}]})],
    };
    let choice = Selection::from_role(&r, "default").unwrap();
    assert_eq!(choice.role_path(), r.roles[0]["target"]);
    assert_eq!(choice.labels(), ("GPT-6.3 Astra".into(), "ChatGPT".into()));
    assert_eq!(choice.effort.unwrap().as_str(), "high");
    assert_eq!(targets(&r, "chat", &[], "").len(), 1);
    assert_eq!(
        targets(&r, "system2", &[], "chatgpt astra")[0].target,
        choice.target
    );
    assert_eq!(targets(&r, "member", &[], "").len(), 2);
    assert_eq!(
        targets(&r, "system1", &[], "checks")[0].target,
        "pools/checks"
    );
}

#[test]
fn targets_merge_published_profile_catalogs_and_keep_configured_model() {
    use alan_agent_protocol::{UiModelChoice, UiProfileModelCatalog};
    use serde_json::json;
    let r = RoutingOverview {
        accounts: vec![
            json!({"id":"commandcode-main","credential":"configured","model":"deepseek/deepseek-v4-flash"}),
            json!({"id":"vertex-main","credential":"configured","model":"gemini-4-neon"}),
        ],
        roles: vec![],
        pools: vec![],
    };
    let catalogs = vec![UiProfileModelCatalog {
        profile: "vertex-main".into(),
        provider: "google_gemini_generate_content".into(),
        models: vec![UiModelChoice {
            model: "gemini-4-carbon".into(),
            supported_reasoning_efforts: vec![],
            default_reasoning_effort: None,
            driver: None,
        }],
    }];
    let all: Vec<String> = targets(&r, "chat", &catalogs, "")
        .into_iter()
        .map(|s| s.target)
        .collect();
    assert!(all.contains(&"commandcode-main::deepseek/deepseek-v4-flash".into()));
    assert!(all.contains(&"vertex-main::gemini-4-neon".into()));
    assert!(all.contains(&"vertex-main::gemini-4-carbon".into()));
}

#[test]
fn chat_picker_detects_one_click_targets_and_resets_tile_override() {
    use alan_agent_protocol::{ReasoningEffort, UiModelChoice, UiProfileModelCatalog};
    let catalogs = vec![UiProfileModelCatalog {
        profile: "vertex-main".into(),
        provider: "google_gemini_generate_content".into(),
        models: vec![
            UiModelChoice {
                model: "gemini-flash".into(),
                supported_reasoning_efforts: vec![],
                default_reasoning_effort: None,
                driver: None,
            },
            UiModelChoice {
                model: "gemini-pro".into(),
                supported_reasoning_efforts: vec![ReasoningEffort::Low, ReasoningEffort::High],
                default_reasoning_effort: None,
                driver: None,
            },
        ],
    }];
    let pool = Selection {
        target: "pools/default".into(),
        effort: None,
    };
    let flash = Selection {
        target: "vertex-main::gemini-flash".into(),
        effort: None,
    };
    let pro = Selection {
        target: "vertex-main::gemini-pro".into(),
        effort: None,
    };
    assert!(supported_efforts_for(&pool, &catalogs, None, None).is_empty());
    assert!(supported_efforts_for(&flash, &catalogs, None, None).is_empty());
    assert_eq!(
        supported_efforts_for(&pro, &catalogs, None, None),
        vec![ReasoningEffort::Low, ReasoningEffort::High]
    );

    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.new_view();
        let id = store.desktop.active_id().expect("draft tile");
        assert_eq!(store.desktop.tile_model(Some(id)), None);
        store.desktop.set_tile_model(id, Some(flash.clone()));
        assert_eq!(store.desktop.tile_model(Some(id)), Some(flash));
        store.desktop.set_tile_model(id, None);
        assert_eq!(store.desktop.tile_model(Some(id)), None);
    });
}
