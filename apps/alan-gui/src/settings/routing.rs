//! The CLI owns credentials and saved role bindings. Edits here are local until Save.
use super::{
    custom_endpoint::{self, CustomEndpointForm, text_field},
    page_header, page_shell, setting_row,
};
use crate::{
    cli_bridge::{RoutingOverview, binding, run_alan_sync, run_alan_sync_with_stdin},
    components::*,
    state::Store,
};
use nsh_core::prelude::*;

const ROLES: [(&str, &str, &str); 3] = [
    ("default", "New chats", "Writes replies and uses tools."),
    (
        "system1",
        "System 1",
        "Quick decisions. Checks proposed actions for risk.",
    ),
    (
        "system2",
        "System 2",
        "Deeper review when a quick decision is uncertain.",
    ),
];

fn field<'a>(line: &'a str, name: &str) -> &'a str {
    line.split(" | ")
        .find_map(|cell| cell.strip_prefix(name))
        .unwrap_or_default()
}

fn account_name(id: &str) -> String {
    match id {
        "chatgpt-main" => "ChatGPT".into(),
        "commandcode-main" => "CommandCode".into(),
        "openrouter-main" => "OpenRouter".into(),
        "vertex-main" => "Vertex AI".into(),
        "opencode_go-main" => "OpenCode Go".into(),
        "typesafe-main" => "TypeSafe Jev".into(),
        _ => id.into(),
    }
}

fn current(r: &RoutingOverview, role: &str) -> String {
    let Some((target, effort)) = binding(&r.roles, role) else {
        return "Not set".into();
    };
    if let Some(pool) = target.strip_prefix("pools/") {
        return format!("Pool · {pool}");
    }
    let Some((account, slug)) = target
        .strip_prefix("accounts/")
        .and_then(|s| s.split_once("/call/"))
    else {
        return target.into();
    };
    let model = model_name(&slug.replace("%2F", "/").replace("%25", "%"));
    let name = account_name(account);
    match effort {
        Some(e) => format!("{model}  ·  {name}  ·  {e}"),
        None => format!("{model}  ·  {name}"),
    }
}

pub fn render(store: Store) -> View {
    let editing = signal("");
    let jev_account = signal(None::<String>);
    let custom = CustomEndpointForm::new(store.custom_endpoint_form_open);
    let show = move |role| {
        custom.close_and_reset();
        editing.set(role);
    };
    let models = move || {
        let mut models = column().gap(px(0.)).child(hairline());
        for (role, title, detail) in ROLES {
            let mut label = row()
                .gap(px(2.))
                .child(body(title).font_weight(FontWeight::MEDIUM));
            if role != "default" {
                let icon = line_glyph(
                    "M12 2a10 10 0 1 0 0 20a10 10 0 1 0 0-20M9 9a3 3 0 1 1 5 2.2Q12 12.4 12 14M12 16.5v1.6",
                    ink::muted,
                    true,
                );
                label = label.child(
                    view()
                        .p(px(4.))
                        .tooltip(crate::desktop::hint(detail))
                        .child(icon),
                );
            }
            let chosen = move || editing.get() == role;
            let action = button(
                move || if chosen() { "Cancel" } else { "Change" },
                Tone::Quiet,
                move || show(if chosen() { "" } else { role }),
            );
            let description = move || {
                if chosen() {
                    detail.to_owned()
                } else {
                    store
                        .routing
                        .with(|r| r.as_ref().map(|r| current(r, role)))
                        .unwrap_or_else(|| "Loading…".into())
                }
            };
            models = models
                .child(super::setting_line(label, description, action))
                .child(when(chosen, move || editor(store, role, editing)))
                .child(hairline());
        }
        models
    };
    let login = move |id: &'static str| {
        let mut args = vec!["login", id];
        let info = if id == "vertex" {
            "Opens your browser and makes Vertex AI the default."
        } else {
            args.push("--no-default");
            "Opens your browser. Your model choices stay unchanged."
        };
        let name = account_name(&format!("{id}-main"));
        store.request_confirm(
            format!("Connect {name}?"),
            info,
            "Open browser",
            move || {
                let args = args.clone();
                connect_account(store, editing, move || run_alan_sync(&args), false);
            },
        );
    };
    let accounts = move || {
        dynamic(move || {
            let Some(r) = store.routing.get() else {
                return column();
            };
            let add = editing.get() == "add";
            let toggle = button(
                if add { "Back" } else { "+ Add account" },
                Tone::Quiet,
                move || show(if add { "" } else { "add" }),
            );
            let title = section(if add { "Add account" } else { "Accounts" });
            let head = row().child(title).child(view().flex_1()).child(toggle);
            let mut list = column().gap(px(0.)).child(head).child(hairline());
            if add {
                if !r.accounts.iter().any(|s| s.starts_with("typesafe-main | ")) {
                    list = list
                        .child(setting_row(
                            "TypeSafe Jev",
                            "System 1 only",
                            button("Add API key", Tone::Quiet, move || {
                                jev_account.set(None);
                                show("jev")
                            }),
                        ))
                        .child(hairline());
                }
                for key in ["chatgpt", "openrouter", "vertex"] {
                    let id = format!("{key}-main");
                    let saved = r.accounts.iter().any(|l| {
                        l.starts_with(&format!("{id} | "))
                            && field(l, "credential=") == "configured"
                    });
                    let title = if saved { "Sign in again" } else { "Sign in" };
                    list = list
                        .child(setting_row(
                            account_name(&id),
                            "Opens your browser",
                            button(title, Tone::Quiet, move || login(key)),
                        ))
                        .child(hairline());
                }
                return list.child(row().py(px(6.)).child(button(
                    "Add custom endpoint",
                    Tone::Quiet,
                    move || custom.toggle(),
                )));
            }
            for (id, line) in r.accounts.iter().filter_map(|l| l.split_once(" | ")) {
                let prefix = format!("accounts/{id}/call/");
                let mut uses = Vec::new();
                for (key, title, _) in ROLES {
                    if binding(&r.roles, key).is_some_and(|(t, _)| t.starts_with(&prefix)) {
                        uses.push(title);
                    }
                }
                let state = match field(line, "credential=") {
                    "unset" => "Sign-in needed".into(),
                    _ if uses.is_empty() => "Not assigned".into(),
                    _ => uses.join(" · "),
                };
                let endpoint = r
                    .connections
                    .iter()
                    .find(|l| l.starts_with(&format!("{id} | ")))
                    .map(|l| field(l, "endpoint="))
                    .unwrap_or_default();
                let hint = [id, endpoint, field(line, "windows=")]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                let balance = match field(line, "balance=") {
                    "unknown" => "",
                    b => b,
                };
                let right = if field(line, "provider=") == "typesafe" {
                    let account = id.to_owned();
                    let label = if field(line, "credential=") == "unset" {
                        "Add API key"
                    } else {
                        "Replace key"
                    };
                    button(label, Tone::Quiet, move || {
                        jev_account.set(Some(account.clone()));
                        show("jev");
                    })
                } else {
                    view().child(small(balance.to_owned()))
                };
                list = list
                    .child(
                        setting_row(account_name(id), state, right)
                            .tooltip(crate::desktop::hint(hint)),
                    )
                    .child(hairline());
            }
            list
        })
    };
    page_shell(
        column()
            .child(page_header(
                "Models & Accounts",
                "Changes apply to new Alan instances.",
                button("Refresh", Tone::Quiet, move || {
                    if !store.cli_busy.get_untracked() {
                        store.refresh_routing()
                    }
                }),
            ))
            .child(dynamic(move || {
                if custom.open.get() {
                    return custom_endpoint::render_card(store, custom);
                }
                match editing.get() {
                    "jev" => jev(store, editing, jev_account.get()),
                    "add" => column().child(accounts()),
                    _ => column().child(models()).child(accounts()),
                }
            }))
            .child(when(move || store.cli_busy.get(), || small("Working…"))),
    )
}

fn jev(store: Store, editing: Signal<&'static str>, account: Option<String>) -> View {
    let hint = account.as_ref().map_or_else(
        || {
            "Save your key, then choose Jev under System 1. Saving does not test the key."
                .to_owned()
        },
        |id| format!("Update the key for {id}. Model assignments stay unchanged."),
    );
    let key = signal(String::new());
    let save_key = move || {
        if store.cli_busy.get_untracked() {
            return;
        }
        let secret = key.get_untracked();
        if secret.trim().is_empty() || secret.trim().contains(['\r', '\n']) {
            store
                .toast
                .set(Some(("Enter one Jev API key.".into(), false)));
            return;
        }
        key.set(String::new());
        let account = account.clone();
        connect_account(
            store,
            editing,
            move || match account {
                Some(id) => run_alan_sync_with_stdin(&["account", "login", &id], secret.trim()),
                None => run_alan_sync_with_stdin(
                    &["account", "add", "jev", "--api-key-stdin"],
                    secret.trim(),
                ),
            },
            true,
        );
    };
    let actions = row()
        .child(button("Get API key ↗", Tone::Quiet, || {
            crate::update::open_external_url("https://console.typesafe.ai/keys")
        }))
        .child(view().flex_1())
        .child(button("Cancel", Tone::Quiet, move || {
            key.set(String::new());
            editing.set("")
        }))
        .child(button("Save key", Tone::Primary, save_key));
    column()
        .gap(px(8.))
        .py(px(8.))
        .child(body("TypeSafe Jev · System 1 only").font_weight(FontWeight::MEDIUM))
        .child(small(hint))
        .child(text_field("TypeSafe API key", key, true))
        .child(actions)
}

fn connect_account(
    store: Store,
    editing: Signal<&'static str>,
    login: impl FnOnce() -> anyhow::Result<String> + Send + 'static,
    jev: bool,
) {
    if store.cli_busy.get_untracked() {
        return;
    }
    store.cli_busy.set(true);
    crate::state::spawn_detached(async move {
        let ok = matches!(blocking(login).await, Ok(Ok(_)));
        store.cli_busy.set(false);
        if ok {
            store.refresh_routing();
            if editing.try_get() == Some(if jev { "jev" } else { "add" }) {
                editing.set(if jev { "system1" } else { "" });
            }
        }
        let msg = match (ok, jev) {
            (true, true) => "Jev key saved. Model assignments are unchanged.",
            (true, false) => "Account connected.",
            (false, true) => "Couldn’t save Jev. Check the key and CLI version.",
            _ => "Sign-in unfinished. Try again.",
        };
        store.toast.set(Some((msg.into(), ok)));
    });
}

fn pool_available(pool: &serde_json::Value, eligible: &[&str]) -> bool {
    let candidates = &pool["candidates"];
    candidates.as_array().is_some_and(|members| {
        members.iter().any(|c| {
            c["account"]
                .as_str()
                .is_some_and(|id| eligible.contains(&id))
                && (pool["cross_model_fallback"] == true || c["model"] == candidates[0]["model"])
        })
    })
}

fn editor(store: Store, role: &'static str, editing: Signal<&'static str>) -> View {
    let selected = signal(String::new());
    column().child(dynamic(move || {
        let Some(r) = store.routing.get() else {
            return column().child(small("Loading accounts…"));
        };
        let mut list = column().gap(px(4.));
        let mut eligible = Vec::new();
        for line in &r.accounts {
            let Some((id, _)) = line.split_once(" | ") else {
                continue;
            };
            let provider = field(line, "provider=");
            if field(line, "credential=") == "unset"
                || (provider == "typesafe" && role != "system1")
            {
                continue;
            }
            let target = format!("accounts/{id}/call/");
            if selected.get() == target {
                let slug = binding(&r.roles, role)
                    .and_then(|(t, _)| t.strip_prefix(&target))
                    .map(|m| m.replace("%2F", "/").replace("%25", "%"))
                    .unwrap_or_else(|| field(line, "model=").into());
                return model_editor(
                    store,
                    role,
                    editing,
                    selected,
                    id.to_owned(),
                    provider,
                    slug,
                );
            }
            eligible.push(id);
            list = list.child(setting_row(
                account_name(id),
                model_name(field(line, "model=")),
                button("Choose", Tone::Quiet, move || selected.set(target.clone())),
            ));
        }
        for pool in &r.pools {
            let Some(id) = pool["id"]
                .as_str()
                .filter(|_| pool_available(pool, &eligible))
            else {
                continue;
            };
            let target = format!("pools/{id}");
            let count = pool["candidates"].as_array().map_or(0, Vec::len);
            let strategy = pool["strategy"]
                .as_str()
                .unwrap_or_default()
                .replace('_', " ");
            list = list.child(setting_row(
                format!("Pool · {id}"),
                format!(
                    "{count} candidate{} · {strategy}",
                    if count == 1 { "" } else { "s" }
                ),
                button("Use pool", Tone::Quiet, move || {
                    save(store, editing, role, target.clone())
                }),
            ));
        }
        if eligible.is_empty() {
            list = list.child(small("Connect an account below first."))
        }
        list
    }))
}

fn model_editor(
    store: Store,
    role: &'static str,
    editing: Signal<&'static str>,
    selected: Signal<String>,
    id: String,
    provider: &str,
    slug: String,
) -> View {
    let form = column().gap(px(8.)).child(
        row()
            .child(body(account_name(&id)))
            .child(view().flex_1())
            .child(button("Change account", Tone::Quiet, move || {
                selected.set(String::new())
            })),
    );
    let model = signal(slug);
    if matches!(provider, "chatgpt" | "openrouter") {
        let catalog = signal(None);
        drop(spawn(async move {
            let result = blocking(move || crate::desktop::fetch_catalog(&id))
                .await
                .ok()
                .flatten();
            let _ = catalog.try_set(Some(result));
        }));
        return column().child(dynamic(move || match catalog.get() {
            Some(Some(data)) => crate::desktop::model_picker(
                store,
                data,
                role,
                move || selected.set(String::new()),
                move || editing.set(""),
            ),
            Some(None) => column()
                .child(small(
                    "Couldn’t load models. Reconnect the account and try again.",
                ))
                .child(button("Back to accounts", Tone::Quiet, move || {
                    selected.set(String::new())
                })),
            None => column().child(small("Checking available models…")),
        }));
    }
    let form = form.child(if provider == "typesafe" {
        column().child(body(move || model.get()))
    } else {
        column()
            .gap(px(5.))
            .child(small("Model ID from this account"))
            .child(text_field("Model ID", model, false))
    });
    form.child(
        row()
            .child(view().flex_1())
            .child(button("Save model", Tone::Primary, move || {
                let model = model.get_untracked();
                let slug = model.trim();
                if slug.is_empty() || slug.contains(char::is_whitespace) {
                    store.toast.set(Some(("Enter a model ID.".into(), false)));
                    return;
                }
                let target = format!(
                    "{}{}",
                    selected.get_untracked(),
                    slug.replace('%', "%25").replace('/', "%2F")
                );
                save(store, editing, role, target);
            })),
    )
}

fn save(store: Store, editing: Signal<&'static str>, role: &'static str, target: String) {
    if store.cli_busy.get_untracked() {
        return;
    }
    store.cli_busy.set(true);
    crate::state::spawn_detached(async move {
        let result = blocking(move || crate::cli_bridge::save_role_sync(role, &target, None)).await;
        store.cli_busy.set(false);
        if let Ok(Ok(r)) = result {
            store.routing.set(Some(r));
            if editing.try_get() == Some(role) {
                editing.set("");
            }
            store
                .toast
                .set(Some(("Model saved for new instances.".into(), true)));
        } else {
            store.toast.set(Some((
                "Couldn’t confirm this change. Refresh to check the saved model.".into(),
                false,
            )));
        }
    });
}

#[test]
fn reads_roles_and_effort() {
    let target = "accounts/commandcode-main/call/deepseek%2Fdeepseek-v4.1-flash";
    let rows = [
        format!("default: {target} (effort=high)"),
        "system1: pools/gate".into(),
        "system2: (unbound)".into(),
    ];
    assert_eq!(binding(&rows, "system1"), Some(("pools/gate", None)));
    assert_eq!(binding(&rows, "system2"), None);
    assert_eq!(binding(&rows, "default"), Some((target, Some("high"))));
    assert_eq!(binding(&rows, "system"), None);
}

#[test]
fn decision_pool_requires_an_eligible_candidate_for_generation() {
    let mut pool = serde_json::json!({"candidates":[{"account":"jev","model":"decision"}]});
    assert!(pool_available(&pool, &["jev"]));
    assert!(!pool_available(&pool, &["chat"]));
    pool["candidates"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"account":"chat","model":"reply"}));
    assert!(!pool_available(&pool, &["chat"]));
    pool["cross_model_fallback"] = true.into();
    assert!(pool_available(&pool, &["chat"]));
}
