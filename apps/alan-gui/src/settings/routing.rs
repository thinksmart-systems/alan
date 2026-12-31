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
mod picker;
mod pools;
mod quota_card;

use alan_agent_protocol::UiProfileModelCatalog;
pub(crate) use picker::chooser;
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
        add(account["model"].as_str().unwrap_or_default());
        for m in &c.models {
            add(&m.model)
        }
        entries.sort_by(|a, b| a.target.cmp(&b.target));
        entries.dedup();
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

pub(crate) fn model_name(model: &str) -> String {
    let slug = model.rsplit('/').next().unwrap_or_default();
    let title = |w: &str| {
        let mut c = w.chars();
        c.next()
            .map(|f| format!("{}{}", f.to_ascii_uppercase(), c.as_str()))
            .unwrap_or_default()
    };
    if let Some(rest) = slug.strip_prefix("deepseek-v") {
        let mut parts = rest.split('-');
        let ver = parts.next().unwrap_or_default();
        let tail = parts.map(title).collect::<Vec<_>>().join(" ");
        return if tail.is_empty() {
            format!("DeepSeek V{ver}")
        } else {
            format!("DeepSeek V{ver} {tail}")
        };
    }
    if let Some(version) = slug.strip_prefix("gpt-") {
        let (number, variant) = version.split_once('-').unwrap_or((version, ""));
        return if variant.is_empty() {
            format!("GPT-{number}")
        } else {
            format!("GPT-{number} {}", title(variant))
        };
    }
    slug.to_owned()
}

pub(crate) fn account_name(id: &str) -> String {
    match id {
        "chatgpt-main" => "ChatGPT".into(),
        "commandcode-main" => "CommandCode".into(),
        "deepseek-main" => "DeepSeek".into(),
        "openrouter-main" => "OpenRouter".into(),
        "vertex-main" => "Vertex AI".into(),
        "opencode_go-main" => "OpenCode Go".into(),
        "opencode_zen-main" => "OpenCode Zen".into(),
        "openai-main" => "OpenAI".into(),
        "anthropic-main" => "Anthropic".into(),
        "typesafe-main" => "TypeSafe Jev".into(),
        _ => id.into(),
    }
}

pub(crate) fn pool_label(pool: &str) -> String {
    pool.trim_start_matches("pools/").replace('-', " ")
}

/// Concise human label for the actual served generation route.
pub(crate) fn provenance_route_label(p: &alan_agent_protocol::UiGenerationProvenance) -> String {
    let actual = format!(
        "{} · {}",
        account_name(&p.actual_account),
        model_name(&p.actual_model)
    );
    match p.requested_pool.as_deref().filter(|s| !s.is_empty()) {
        Some(pool) => format!("{} → {actual}", pool_label(pool)),
        None => actual,
    }
}

/// Human fallback origin (`<Account> · <Model>`) when a pool fell back.
pub(crate) fn provenance_fallback_origin(
    p: &alan_agent_protocol::UiGenerationProvenance,
) -> Option<String> {
    let acc = p
        .fallback_from_account
        .as_deref()
        .filter(|s| !s.is_empty())?;
    let mut text = account_name(acc);
    if let Some(m) = p.fallback_from_model.as_deref().filter(|s| !s.is_empty()) {
        text.push_str(" · ");
        text.push_str(&model_name(m));
    }
    Some(text)
}

fn binding_label(b: &alan_agent_protocol::UiModelBinding) -> String {
    let mut text = if b.provider == "pool" {
        format!("{} · Pool", pool_label(&b.profile))
    } else {
        format!("{} · {}", account_name(&b.profile), model_name(&b.model))
    };
    if let Some(e) = b.reasoning.effort {
        text.push_str(&format!(" · {e}"));
    }
    text
}

/// Live model selection, actual routing, fallback, pool health, and System 1 section for Inspector › Usage.
pub(crate) fn usage_routing_section(store: Store) -> View {
    use crate::model::{Activity, fallback_badge_label, human_reason};
    view().child(dynamic(move || {
        let Some(i) = store.focused() else {
            return view();
        };
        let mut col = column().gap(px(8.)).child(section("Model & routing"));
        let override_sel = store.desktop.tile_model(None);
        let next_label = override_sel
            .as_ref()
            .map(|s| {
                let (name, src) = s.labels();
                let mut t = if s.target.starts_with("pools/") {
                    format!("{name} · {src}")
                } else {
                    format!("{src} · {name}")
                };
                if let Some(e) = s.effort {
                    t.push_str(&format!(" · {e}"));
                }
                format!("{t} (this chat)")
            })
            .or_else(|| i.snap.next_model.as_ref().map(binding_label));
        if let Some(next) = next_label {
            col = col.child(
                column()
                    .gap(px(2.))
                    .child(small("Next turn"))
                    .child(mono_small(next).text_color(ink::text)),
            );
        }
        if i.snap.activity == Activity::Running
            && let Some(active) = &i.snap.active_model
        {
            col = col.child(
                column()
                    .gap(px(2.))
                    .child(small("Active"))
                    .child(mono_small(binding_label(active)).text_color(ink::text)),
            );
        }
        if let Some(prov) = &i.snap.last_generation {
            let mut block = column()
                .gap(px(3.))
                .child(small("Last served"))
                .child(mono_small(provenance_route_label(prov)).text_color(ink::text));
            if let Some(badge) = fallback_badge_label(prov) {
                block = block.child(row().child(tag_toned(badge, ink::wait, ink::warn_wash)));
                if let Some(from) = provenance_fallback_origin(prov) {
                    block = block.child(caption(format!("from {from}")));
                }
            }
            col = col.child(block);
        }
        col = col.child(quota_card::render_inspector_active_quota(
            store,
            &i,
            override_sel.as_ref(),
        ));
        if !i.snap.pool_statuses.is_empty() {
            let mut pools_col = column().gap(px(4.)).child(small("Pools"));
            for p in &i.snap.pool_statuses {
                let mut meta =
                    format!("{} · {}/{} ready", pool_label(&p.pool), p.eligible, p.total);
                if let Some(pin) = &p.pin {
                    meta.push_str(&format!(" · pin {}", account_name(pin)));
                } else if let Some(sticky) = &p.sticky {
                    meta.push_str(&format!(" · sticky {}", account_name(sticky)));
                }
                pools_col = pools_col.child(mono_small(meta).text_color(ink::text));
                for cd in &p.cooling {
                    pools_col = pools_col.child(
                        caption(format!(
                            "  {} cooling {}s ({})",
                            account_name(&cd.account),
                            cd.remaining_secs,
                            human_reason(&cd.kind)
                        ))
                        .text_color(ink::wait),
                    );
                }
            }
            col = col.child(pools_col);
        }
        if let Some(s1) = &i.snap.system1 {
            let who = match (
                s1.actual_account
                    .as_deref()
                    .or(s1.evaluator_profile.as_deref()),
                s1.actual_model.as_deref().or(s1.evaluator_model.as_deref()),
            ) {
                (Some(a), Some(m)) => format!("{} · {}", account_name(a), model_name(m)),
                (Some(a), None) => account_name(a),
                (None, Some(m)) => model_name(m),
                (None, None) => "standby".into(),
            };
            let counts = format!(
                "{} allow · {} deny · {} escalate",
                s1.allows, s1.denies, s1.escalations
            );
            col = col.child(
                column()
                    .gap(px(2.))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(small("System 1"))
                            .child(tag(s1.calibration.as_str())),
                    )
                    .child(mono_small(who).text_color(ink::text))
                    .child(caption(counts)),
            );
        }
        if !i.snap.llm_events.is_empty() {
            let mut ev_col = column().gap(px(3.)).child(small("Recent routing"));
            for ev in i.snap.llm_events.iter().rev().take(4) {
                let mut parts = vec![ev.kind.clone()];
                if let Some(pool) = &ev.pool {
                    parts.push(pool_label(pool));
                }
                if let Some(acc) = &ev.account {
                    let mut target = account_name(acc);
                    if let Some(m) = &ev.model {
                        target.push_str(" · ");
                        target.push_str(&model_name(m));
                    }
                    parts.push(target);
                }
                if let Some(reason) = &ev.reason {
                    parts.push(human_reason(reason));
                }
                let line = mono_small(parts.join(" · "));
                ev_col = ev_col.child(if ev.is_attention() {
                    line.text_color(ink::wait)
                } else {
                    line
                });
            }
            col = col.child(ev_col);
        }
        for entry in &i.snap.llm_summary {
            if let Some((k, v)) = entry.split_once(": ")
                && k.trim() == "accounts"
            {
                let names = v
                    .split(',')
                    .map(|id| account_name(id.trim()))
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ");
                if !names.is_empty() {
                    col = col.child(
                        column()
                            .gap(px(2.))
                            .child(small("Accounts"))
                            .child(mono_small(names).text_color(ink::text)),
                    );
                }
            }
        }
        col
    }))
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
            let ids = r
                .accounts
                .iter()
                .filter(|a| eligible(a, role))
                .filter_map(|a| a["id"].as_str())
                .collect::<Vec<_>>();
            if let Some((account, _)) = choice.target.split_once("::") {
                ids.contains(&account)
            } else {
                r.pools.iter().any(|p| {
                    Some(p["id"].as_str().unwrap_or_default())
                        == choice.target.strip_prefix("pools/")
                        && pool_available(p, &ids)
                })
            }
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
        .child(
            button_sized_view("Get API key", Tone::Quiet, BtnSize::Sm)
                .child(symbol_sized(
                    include_str!("../../assets/iconmcp/arrow-up-right.path"),
                    14.,
                    ink::muted,
                ))
                .on_press(|| crate::update::open_external_url("https://console.typesafe.ai/keys")),
        )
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

fn is_openai_o_series(lower: &str) -> bool {
    ["o1", "o3", "o4"].iter().any(|prefix| {
        lower
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', ' ', '.']))
    })
}

fn match_provider_mark(lower: &str) -> Option<&'static str> {
    if lower.starts_with("gpt")
        || lower.starts_with("chatgpt")
        || lower.starts_with("openai")
        || lower.starts_with("codex")
        || is_openai_o_series(lower)
    {
        return Some(include_str!("../../assets/providers/openai.path"));
    }
    if lower.starts_with("openrouter") {
        return Some(include_str!("../../assets/providers/openrouter.path"));
    }
    if lower.starts_with("deepseek") {
        return Some(include_str!("../../assets/providers/deepseek.path"));
    }
    if lower.starts_with("vertex") {
        return Some(include_str!("../../assets/providers/vertexai.path"));
    }
    if lower.starts_with("gemini") {
        return Some(include_str!("../../assets/providers/gemini.path"));
    }
    if lower.starts_with("google") {
        return Some(include_str!("../../assets/providers/google.path"));
    }
    if lower.starts_with("claude") {
        return Some(include_str!("../../assets/providers/claude.path"));
    }
    if lower.starts_with("anthropic") {
        return Some(include_str!("../../assets/providers/anthropic.path"));
    }
    if lower.starts_with("qwen") {
        return Some(include_str!("../../assets/providers/qwen.path"));
    }
    if lower.starts_with("kimi") {
        return Some(include_str!("../../assets/providers/kimi.path"));
    }
    if lower.starts_with("moonshot") {
        return Some(include_str!("../../assets/providers/moonshot.path"));
    }
    if lower.starts_with("minimax") {
        return Some(include_str!("../../assets/providers/minimax.path"));
    }
    if lower.starts_with("zhipu") || lower.starts_with("glm") || lower.starts_with("zai") {
        return Some(include_str!("../../assets/providers/zhipu.path"));
    }
    if lower.starts_with("grok") {
        return Some(include_str!("../../assets/providers/grok.path"));
    }
    if lower.starts_with("xai") || lower.starts_with("x-ai") {
        return Some(include_str!("../../assets/providers/xai.path"));
    }
    if lower.starts_with("meta") || lower.starts_with("llama") {
        return Some(include_str!("../../assets/providers/meta.path"));
    }
    if lower.starts_with("mistral")
        || lower.starts_with("codestral")
        || lower.starts_with("pixtral")
        || lower.starts_with("devstral")
    {
        return Some(include_str!("../../assets/providers/mistral.path"));
    }
    if lower.starts_with("ollama") {
        return Some(include_str!("../../assets/providers/ollama.path"));
    }
    None
}

pub(crate) fn provider_mark_path(name: &str) -> Option<&'static str> {
    let lower = name.trim().to_ascii_lowercase();
    if let Some((vendor, model)) = lower.split_once('/') {
        return match_provider_mark(model).or_else(|| match_provider_mark(vendor));
    }
    match_provider_mark(&lower)
}

pub(crate) fn symbol(name: &str) -> View {
    if let Some(path) = provider_mark_path(name) {
        return brand_mark(path, 16., ink::text);
    }
    let lower = name.trim().to_ascii_lowercase();
    let (path, tint): (&'static str, fn() -> Hsla) = match lower.as_str() {
        "pool" => (
            include_str!("../../assets/iconmcp/layers.path"),
            ink::accent,
        ),
        "pools" => (include_str!("../../assets/iconmcp/layers.path"), ink::text),
        "accounts" => (include_str!("../../assets/iconmcp/user.path"), ink::text),
        "commandcode" => (
            include_str!("../../assets/iconmcp/terminal.path"),
            ink::text,
        ),
        _ => (
            include_str!("../../assets/iconmcp/model-cube.path"),
            ink::text,
        ),
    };
    crate::components::symbol(path, tint)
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

fn models(store: Store) -> View {
    let mut page = column().gap(px(0.)).child(display("Models")).child(
        small("For new conversations. Open chats keep their settings.")
            .mt(px(4.))
            .mb(px(18.)),
    );
    for (i, (role, title, help)) in ROLES.into_iter().enumerate() {
        if i == 1 {
            page = page.child(
                body("Checks & reviews")
                    .font_weight(FontWeight::MEDIUM)
                    .mt(px(24.))
                    .mb(px(9.)),
            )
        }
        let selected = move || {
            store
                .routing
                .with(|r| Selection::from_role(r.as_ref()?, role))
        };
        let hint = symbol_sized(
            include_str!("../../assets/iconmcp/help-circle.path"),
            14.,
            ink::muted,
        );
        let label = row()
            .gap(px(4.))
            .child(body(title).font_weight(FontWeight::MEDIUM))
            .child(view().tooltip(crate::desktop::hint(help)).child(hint));
        let value = dynamic(move || {
            let Some(choice) = selected() else {
                return row().child(body("Choose…").text_color(ink::accent));
            };
            let (name, mut source) = choice.labels();
            let icon = symbol(if source == "Pool" { "Pool" } else { &name });
            if let Some(e) = choice.effort {
                source.push_str(&format!(" · {e}"))
            }
            let detail = column()
                .gap(px(1.))
                .items_end()
                .min_w(px(0.))
                .child(body(name).text_color(ink::accent).truncate())
                .child(small(source).truncate());
            row().min_w(px(0.)).child(icon).child(detail)
        });
        let subtitle = ["New conversations", "Quick checks", "Second opinion"][i];
        let trigger = row()
            .w_full()
            .py(px(10.))
            .px(px(3.))
            .cursor_pointer()
            .hover(|s| s.bg(ink::hover()))
            .child(column().gap(px(2.)).child(label).child(small(subtitle)))
            .child(view().flex_1())
            .child(value)
            .child(dropdown_chevron(true));
        page =
            page.child(hairline())
                .child(chooser(store, role, selected, trigger, move |choice| {
                    save_role(store, role, choice)
                }));
    }
    page.child(hairline())
}

pub fn render(store: Store) -> View {
    let tab = store.settings_tab;
    let mut content = column().gap(px(0.)).flex_1().min_h(px(0.));
    content = content.child(when(
        move || compact(store),
        move || {
            let mut nav = row()
                .px(px(5.))
                .gap(px(2.))
                .h(px(35.))
                .bg(ink::sidebar)
                .child(
                    view()
                        .p(px(6.))
                        .cursor_pointer()
                        .child(symbol_sized(
                            include_str!("../../assets/iconmcp/chevron-left.path"),
                            15.,
                            ink::text,
                        ))
                        .on_press(move || store.open_settings_tab(SettingsTab::General)),
                );
            for (key, title) in [
                (SettingsTab::Routing, "Models"),
                (SettingsTab::Accounts, "Accounts"),
                (SettingsTab::Pools, "Pools"),
            ] {
                nav = nav.child(
                    row()
                        .gap(px(5.))
                        .px(px(7.))
                        .h(px(30.))
                        .cursor_pointer()
                        .hover(|s| s.bg(ink::hover()))
                        .child(symbol(title))
                        .child(body(title).text_color(move || {
                            if tab.get() == key {
                                ink::accent()
                            } else {
                                ink::muted()
                            }
                        }))
                        .on_press(move || store.open_settings_tab(key)),
                );
            }
            nav
        },
    ));
    content.child(
        scroll().flex_1().min_h(px(0.)).child(
            column().items_center().w_full().p(px(19.)).child(
                column()
                    .gap(px(0.))
                    .max_w(px(690.))
                    .w_full()
                    .child(dynamic(move || match tab.get() {
                        SettingsTab::Accounts => accounts::render(store),
                        SettingsTab::Pools => pools::render(store),
                        _ => models(store),
                    }))
                    .child(when(
                        move || store.cli_busy.get(),
                        || small("Working…").mt(px(10.)),
                    )),
            ),
        ),
    )
}
pub(crate) fn compact(store: Store) -> bool {
    matches!(
        store.settings_tab.get(),
        SettingsTab::Routing | SettingsTab::Accounts | SettingsTab::Pools
    ) && store.desktop.settings_width() < 620.
}

#[cfg(test)]
mod provider_mark_tests {
    use super::provider_mark_path;

    #[test]
    fn resolves_official_provider_and_model_marks_and_parses_all_paths() {
        let cases = [
            (
                "ChatGPT",
                include_str!("../../assets/providers/openai.path"),
            ),
            (
                "GPT-5.4",
                include_str!("../../assets/providers/openai.path"),
            ),
            (
                "o3-mini",
                include_str!("../../assets/providers/openai.path"),
            ),
            (
                "OpenRouter",
                include_str!("../../assets/providers/openrouter.path"),
            ),
            (
                "DeepSeek V3",
                include_str!("../../assets/providers/deepseek.path"),
            ),
            (
                "Vertex AI",
                include_str!("../../assets/providers/vertexai.path"),
            ),
            (
                "gemini-2.5-pro",
                include_str!("../../assets/providers/gemini.path"),
            ),
            ("Google", include_str!("../../assets/providers/google.path")),
            (
                "anthropic/claude-sonnet-4",
                include_str!("../../assets/providers/claude.path"),
            ),
            (
                "Anthropic",
                include_str!("../../assets/providers/anthropic.path"),
            ),
            (
                "qwen3-coder",
                include_str!("../../assets/providers/qwen.path"),
            ),
            ("kimi-k2", include_str!("../../assets/providers/kimi.path")),
            (
                "moonshot-v1",
                include_str!("../../assets/providers/moonshot.path"),
            ),
            (
                "MiniMax-M1",
                include_str!("../../assets/providers/minimax.path"),
            ),
            ("glm-4.5", include_str!("../../assets/providers/zhipu.path")),
            (
                "x-ai/grok-3",
                include_str!("../../assets/providers/grok.path"),
            ),
            ("xAI", include_str!("../../assets/providers/xai.path")),
            (
                "meta-llama/llama-3.3",
                include_str!("../../assets/providers/meta.path"),
            ),
            (
                "mistral-large",
                include_str!("../../assets/providers/mistral.path"),
            ),
            ("Ollama", include_str!("../../assets/providers/ollama.path")),
        ];
        for (name, expected) in cases {
            let resolved = provider_mark_path(name)
                .unwrap_or_else(|| panic!("expected official provider mark for {name}"));
            assert_eq!(resolved, expected, "wrong mark for {name}");
            let ops = nsh_core::canvas::parse_svg_path(resolved);
            assert!(!ops.is_empty(), "empty parsed SVG path for {name}");
        }
        for non_provider in ["Pool", "Pools", "Accounts", "CommandCode", "custom-local"] {
            assert!(
                provider_mark_path(non_provider).is_none(),
                "unexpected provider mark for {non_provider}"
            );
        }
    }
}
