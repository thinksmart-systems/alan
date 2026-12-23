//! The CLI owns credentials and saved role bindings. Edits here are local until Save.
use super::{
    custom_endpoint::{self, CustomEndpointForm, text_field},
    setting_row,
};
use crate::{
    cli_bridge::{RoutingOverview, binding, run_alan_sync, run_alan_sync_with_stdin},
    components::*,
    state::{SettingsTab, Store},
};
use nsh_core::prelude::*;

mod accounts;

use alan_agent_protocol::UiProfileModelCatalog;

use serde_json::Value;

fn load_catalog(id: String, catalogs: Signal<Vec<UiProfileModelCatalog>>, status: Signal<String>) {
    status.set("Loading catalog…".into());
    drop(spawn(async move {
        if let Ok(Some(c)) = blocking(move || crate::desktop::fetch_catalog(&id)).await {
            if let Some(mut list) = catalogs.try_get() {
                list.retain(|x| x.profile != c.profile);
                list.push(c);
                catalogs.set(list);
                let _ = status.try_set(String::new());
            }
        } else {
            let _ = status.try_set("Catalog unavailable. Check this account.".into());
        }
    }));
}

fn account_models(
    r: &RoutingOverview,
    account: &Value,
    catalogs: &[UiProfileModelCatalog],
) -> Vec<Selection> {
    let Some(id) = account["id"].as_str() else {
        return vec![];
    };
    let mut entries = Vec::new();
    let mut add = |model: &str| {
        if !model.is_empty() {
            entries.push(Selection {
                target: format!("{id}::{model}"),
                effort: None,
            })
        }
    };
    if let Some(c) = catalogs.iter().find(|c| c.profile == id) {
        for m in &c.models {
            add(&m.model)
        }
    } else {
        add(account["model"].as_str().unwrap_or_default());
        for (role, _, _) in ROLES {
            if let Some(choice) = Selection::from_role(r, role)
                && let Some((a, m)) = choice.target.split_once("::")
                && a == id
            {
                add(m)
            }
        }
        for pool in &r.pools {
            for c in pool["candidates"].as_array().into_iter().flatten() {
                if c["account"] == id
                    && let Some(model) = c["model"].as_str()
                {
                    add(model)
                }
            }
        }
        entries.sort_by(|a, b| a.target.cmp(&b.target));
        entries.dedup();
    }
    entries
}

pub(crate) use crate::submissions::Selection;
impl Selection {
    pub fn from_role(r: &RoutingOverview, role: &str) -> Option<Self> {
        let (target, effort) = binding(&r.roles, role)?;
        let target = if let Some((id, model)) = target
            .strip_prefix("accounts/")
            .and_then(|t| t.split_once("/call/"))
        {
            format!("{id}::{}", model.replace("%2F", "/").replace("%25", "%"))
        } else {
            target.to_string()
        };
        Some(Self {
            target,
            effort: effort.and_then(|e| e.parse().ok()),
        })
    }
    fn role_path(&self) -> String {
        if let Some((id, model)) = self.target.split_once("::") {
            format!(
                "accounts/{id}/call/{}",
                model.replace('%', "%25").replace('/', "%2F")
            )
        } else {
            self.target.clone()
        }
    }
    pub fn labels(&self) -> (String, String) {
        if let Some((id, m)) = self.target.split_once("::") {
            (model_name(m), account_name(id))
        } else {
            (
                self.target.trim_start_matches("pools/").replace('-', " "),
                "Pool".into(),
            )
        }
    }
}

const ROLES: [(&str, &str, &str); 3] = [
    ("default", "Default", "Writes replies and uses tools."),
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

fn eligible(account: &Value, role: &str) -> bool {
    account["credential"] != "unset"
        && (account["provider"] != "typesafe" || matches!(role, "system1" | "member"))
}

fn use_for(store: Store, r: &RoutingOverview, choice: Selection) -> View {
    let anchor = element_ref();
    let open = signal(false);
    let roles = ROLES
        .into_iter()
        .filter(|(role, _, _)| {
            choice.target.split_once("::").is_some_and(|(account, _)| {
                r.accounts
                    .iter()
                    .any(|a| a["id"] == account && eligible(a, role))
            })
        })
        .collect::<Vec<_>>();
    if roles.is_empty() {
        return view();
    }
    let close = move || open.set(false);
    view()
        .child(button("Use for…", Tone::Quiet, move || open.set(true)).element_ref(&anchor))
        .child(when(
            move || open.get(),
            move || {
                let mut list = column()
                    .w(px(176.))
                    .gap(px(1.))
                    .bg(ink::card)
                    .p(px(4.))
                    .border_1()
                    .border_color(ink::line_strong)
                    .shadow(floating());
                for &(role, title, _) in &roles {
                    let picked = choice.clone();
                    list = list.child(button(title, Tone::Quiet, move || {
                        close();
                        save_role(store, role, picked.clone())
                    }))
                }
                nsh_core::element::overlay()
                    .anchor(&anchor)
                    .placement(nsh_core::overlay::Placement::Bottom)
                    .align(nsh_core::overlay::Align::End)
                    .on_cancel(close)
                    .on_press_outside(move |_: &Point<Points>| close())
                    .child(list)
            },
        ))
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
                editing.set("");
                if jev {
                    store.open_settings_tab(SettingsTab::Routing);
                }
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

fn save_role(store: Store, role: &'static str, choice: Selection) {
    if store.cli_busy.get_untracked() {
        return;
    }
    store.cli_busy.set(true);
    crate::state::spawn_detached(async move {
        let result = blocking(move || {
            crate::cli_bridge::save_role_sync(
                role,
                &choice.role_path(),
                choice.effort.map(|e| e.to_string()).as_deref(),
            )
        })
        .await;
        store.cli_busy.set(false);
        if let Ok(Ok(r)) = result {
            store.routing.set(Some(r));
            store
                .toast
                .set(Some(("Saved for new conversations.".into(), true)));
        } else {
            store.toast.set(Some((
                "Couldn’t confirm this change. Refresh to check the saved model.".into(),
                false,
            )));
        }
    });
}

pub fn render(store: Store) -> View {
    let editing = signal("");
    let show = move |role| editing.set(role);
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
                        .with(|r| r.as_ref().and_then(|r| Selection::from_role(r, role)))
                        .map(|s| {
                            let (name, source) = s.labels();
                            format!("{name} · {source}")
                        })
                        .unwrap_or_else(|| "Not set".into())
                }
            };
            models = models
                .child(super::setting_line(label, description, action))
                .child(when(chosen, move || editor(store, role, editing)))
                .child(hairline());
        }
        models
    };

    super::page_shell(
        column()
            .child(display("Models"))
            .child(models())
            .child(accounts::render(store)),
    )
}
fn editor(store: Store, role: &'static str, editing: Signal<&'static str>) -> View {
    let selected = signal(String::new());
    column().child(dynamic(move || {
        let Some(r) = store.routing.get() else {
            return column().child(small("Loading accounts…"));
        };
        let mut list = column().gap(px(4.));
        let mut ids = Vec::new();
        for line in &r.accounts {
            let Some(id) = line["id"].as_str() else {
                continue;
            };
            if !eligible(line, role) {
                continue;
            }
            let provider = line["provider"].as_str().unwrap_or_default();
            let target = format!("accounts/{id}/call/");
            if selected.get() == target {
                let slug = binding(&r.roles, role)
                    .and_then(|(t, _)| t.strip_prefix(&target))
                    .map(|m| m.replace("%2F", "/").replace("%25", "%"))
                    .unwrap_or_else(|| line["model"].as_str().unwrap_or_default().into());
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
            ids.push(id);
            list = list.child(setting_row(
                account_name(id),
                model_name(line["model"].as_str().unwrap_or_default()),
                button("Choose", Tone::Quiet, move || selected.set(target.clone())),
            ));
        }
        for pool in &r.pools {
            let Some(id) = pool["id"].as_str().filter(|_| pool_available(pool, &ids)) else {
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
                    save_role(
                        store,
                        role,
                        Selection {
                            target: target.clone(),
                            effort: None,
                        },
                    );
                    editing.set("");
                }),
            ));
        }
        if ids.is_empty() {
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
                save_role(
                    store,
                    role,
                    Selection {
                        target: format!("{id}::{slug}"),
                        effort: None,
                    },
                );
                editing.set("");
            })),
    )
}
