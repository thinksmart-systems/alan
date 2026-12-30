//! Quota & Usage UI components for Settings › Accounts › Detail and
//! Inspector › Usage.
//!
//! View layer stays thin: all metric derivation, pace computation, and URL
//! validation live in [`crate::model::quota`]. Billing Admin keys are piped
//! strictly via stdin and cleared from transient local signals immediately on
//! save, cancel, or navigation.

use super::*;
use crate::client::Snapshot;
use crate::model::{
    PaceStatus, QuotaCardModel, QuotaTone, resolve_active_account, validate_https_console_url,
};

fn tone_fg(tone: QuotaTone) -> fn() -> Hsla {
    match tone {
        QuotaTone::Neutral => ink::text,
        QuotaTone::Warn => ink::wait,
        QuotaTone::Alert => ink::danger,
    }
}

pub(super) fn tone_muted_fg(tone: QuotaTone) -> fn() -> Hsla {
    match tone {
        QuotaTone::Neutral => ink::muted,
        QuotaTone::Warn => ink::wait,
        QuotaTone::Alert => ink::danger,
    }
}

fn pace_pill(pace: PaceStatus) -> View {
    match pace {
        PaceStatus::Normal => tag(pace.label()),
        PaceStatus::Fast => warn_pill(pace.label()),
        PaceStatus::Critical => danger_pill(pace.label()),
    }
}

/// Sleek horizontal quota utilization bar (`used_pct` in `0.0..=1.0`) tinted
/// by pace/remaining health tone.
fn quota_bar(used_pct: f32, tone: QuotaTone) -> View {
    let clamped = used_pct.clamp(0.0, 1.0);
    let fill = match tone {
        QuotaTone::Alert => ink::danger,
        QuotaTone::Warn => ink::wait,
        QuotaTone::Neutral => ink::accent,
    };
    view()
        .relative()
        .w_full()
        .h(px(5.0))
        .rounded(px(999.0))
        .bg(ink::well)
        .overflow_hidden()
        .child(
            view()
                .h_full()
                .rounded(px(999.0))
                .w(move || Length::from(Percentage(clamped)))
                .bg(fill),
        )
        .child(crate::tactile::overlay(999.0, crate::tactile::well))
}

fn render_window_row(win: &crate::model::WindowRow) -> View {
    let mut top = row().gap(px(6.0)).child(
        small(win.label.clone())
            .text_color(ink::text)
            .font_weight(FontWeight::MEDIUM),
    );
    if let Some(pace) = win.pace {
        top = top.child(pace_pill(pace));
    }
    if let Some(src) = win.source_badge {
        top = top.child(tag(src));
    }
    top = top
        .child(view().flex_1())
        .child(mono_small(win.remaining_label.clone()).text_color(tone_fg(win.tone)));

    let mut block = column().gap(px(4.0)).child(top);
    if let Some(used_pct) = win.used_pct {
        block = block.child(quota_bar(used_pct, win.tone));
    }
    if win.used_label.is_some() || win.reset_text.is_some() {
        let mut foot = row().gap(px(8.0));
        if let Some(used) = &win.used_label {
            foot = foot.child(caption(used.clone()));
        }
        foot = foot.child(view().flex_1());
        if let Some(reset) = &win.reset_text {
            foot = foot.child(caption(reset.clone()));
        }
        block = block.child(foot);
    }
    block
}

/// Renders the **Quota & Usage** card on Settings › Accounts › Detail View,
/// directly above `Models`.
pub(super) fn render_detail_card(
    store: Store,
    account: &Value,
    billing_open: Signal<bool>,
    billing_draft: Signal<String>,
) -> View {
    let now_unix = chrono::Utc::now().timestamp();
    let model = QuotaCardModel::from_account_json(account, now_unix);
    let account_id = model.account_id.clone();

    let mut header_left = row()
        .gap(px(6.0))
        .flex_wrap()
        .flex_1()
        .min_w(px(0.0))
        .child(group_label("Quota & Usage"));
    if let Some(plan) = &model.plan {
        header_left = header_left.child(tag(plan.clone()));
    }
    if let Some(src) = model.source_label {
        header_left = header_left.child(tag(src));
    }

    let refresh_id = account_id.clone();
    let busy_id = account_id.clone();
    let refresh_btn = leading_icon_button(
        include_str!("../../../assets/iconmcp/refresh.path"),
        move || {
            if store.quota_refresh.is_refreshing_account(&busy_id) {
                "Refreshing…"
            } else {
                "Refresh quota"
            }
        },
        Tone::Plain,
        move || store.force_refresh_quotas(Some(refresh_id.clone())),
    );
    let freshness_label = model
        .freshness
        .clone()
        .unwrap_or_else(|| "Not checked yet".into());

    let mut content = card()
        .p(px(14.0))
        .gap(px(12.0))
        .mt(px(12.0))
        .mb(px(14.0))
        .child(
            row()
                .flex_wrap()
                .gap(px(8.0))
                .child(header_left)
                .child(caption(freshness_label))
                .child(refresh_btn),
        );

    if let Some(cooldown) = &model.cooldown_text {
        content = content.child(
            view()
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(R_SM))
                .bg(ink::warn_wash)
                .child(small(cooldown.clone()).text_color(ink::wait)),
        );
    }

    if !model.balances.is_empty() {
        let mut bal_col = column().gap(px(8.0));
        for bal in &model.balances {
            let mut item = column().gap(px(2.0)).child(
                row()
                    .gap(px(8.0))
                    .child(small(bal.label.clone()).text_color(ink::text))
                    .child(view().flex_1())
                    .child(
                        mono(bal.primary_value.clone())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tone_fg(bal.tone)),
                    ),
            );
            if let Some(detail) = &bal.detail {
                item = item.child(caption(detail.clone()));
            }
            bal_col = bal_col.child(item);
        }
        content = content.child(bal_col);
    }

    if !model.windows.is_empty() {
        if !model.balances.is_empty() {
            content = content.child(hairline());
        }
        let mut win_col = column().gap(px(10.0));
        for win in &model.windows {
            win_col = win_col.child(render_window_row(win));
        }
        content = content.child(win_col);
    }

    if !model.reported_spend.is_empty() {
        let mut spend_row = row().flex_wrap().gap(px(16.0));
        for s in &model.reported_spend {
            spend_row = spend_row.child(
                column()
                    .gap(px(1.0))
                    .child(caption(s.label))
                    .child(mono(s.value.clone()).text_color(ink::text)),
            );
        }
        content = content.child(hairline()).child(
            column()
                .gap(px(6.0))
                .child(caption("Reported spend (upstream)"))
                .child(spend_row),
        );
    }

    if model.detail_note.is_some() || model.console_url.is_some() {
        let mut note_col = column().gap(px(8.0));
        if let Some(note) = &model.detail_note {
            note_col = note_col.child(match model.detail_tone {
                QuotaTone::Alert => view()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(R_SM))
                    .bg(ink::danger_wash)
                    .child(small(note.clone()).text_color(ink::danger)),
                QuotaTone::Warn => view()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(R_SM))
                    .bg(ink::warn_wash)
                    .child(small(note.clone()).text_color(ink::wait)),
                QuotaTone::Neutral => view().child(small(note.clone())),
            });
        }
        if let Some(url) = model.console_url.clone() {
            note_col = note_col.child(
                row().child(
                    button_sized_view("Open Billing Console", Tone::Plain, BtnSize::Xs)
                        .child(symbol_sized(
                            include_str!("../../../assets/iconmcp/arrow-up-right.path"),
                            13.0,
                            ink::muted,
                        ))
                        .on_press(move || crate::update::open_external_url(&url)),
                ),
            );
        }
        content = content.child(note_col);
    }

    // Separate Alan local usage ledger section (never conflated with upstream balances).
    let local_head_right = model
        .local_usage_updated
        .clone()
        .unwrap_or_else(|| "Tracked locally".into());
    let mut local_col = column().gap(px(6.0)).child(
        row()
            .gap(px(8.0))
            .child(caption("Alan local usage"))
            .child(view().flex_1())
            .child(caption(local_head_right)),
    );
    if model.local_usage.is_empty() {
        local_col = local_col.child(caption("No local requests recorded yet."));
    } else {
        let mut stats = row().flex_wrap().gap(px(16.0));
        for u in &model.local_usage {
            stats = stats.child(
                column()
                    .gap(px(1.0))
                    .child(caption(u.label))
                    .child(mono_small(u.summary.clone()).text_color(ink::text)),
            );
        }
        local_col = local_col.child(stats);
    }
    content = content.child(hairline()).child(local_col);

    // Optional read-only Admin billing key section for official OpenAI / Anthropic accounts.
    if model.supports_billing_key {
        content = content.child(hairline()).child(render_billing_key_section(
            store,
            account_id,
            model.has_billing_key,
            billing_open,
            billing_draft,
        ));
    }

    content
}

fn render_billing_key_section(
    store: Store,
    account_id: String,
    has_billing_key: bool,
    billing_open: Signal<bool>,
    billing_draft: Signal<String>,
) -> View {
    let save_id = account_id.clone();
    let clear_id = account_id;

    column()
        .gap(px(6.0))
        .child(
            row()
                .gap(px(8.0))
                .child(
                    small("Billing Admin Key")
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ink::text),
                )
                .child(super::super::status_pill(
                    if has_billing_key {
                        "Configured"
                    } else {
                        "Optional"
                    },
                    has_billing_key,
                )),
        )
        .child(caption(
            "Optional read-only org Admin key for upstream spend reporting. Sent via stdin to Host SecretStore and cleared immediately from memory.",
        ))
        .child(when(
            move || !billing_open.get(),
            move || {
                let clear_target = clear_id.clone();
                let mut actions = row().gap(px(8.0)).child(button_sized(
                    if has_billing_key {
                        "Replace billing key"
                    } else {
                        "Add billing key"
                    },
                    Tone::Plain,
                    BtnSize::Xs,
                    move || {
                        billing_draft.set(String::new());
                        billing_open.set(true);
                    },
                ));
                if has_billing_key {
                    actions = actions.child(button_sized(
                        "Clear billing key",
                        Tone::Danger,
                        BtnSize::Xs,
                        move || {
                            let target = clear_target.clone();
                            store.request_confirm(
                                "Remove billing key?",
                                "Removes the stored read-only Admin billing key from Host SecretStore.",
                                "Remove key",
                                move || store.clear_billing_key(target.clone()),
                            );
                        },
                    ));
                }
                actions
            },
        ))
        .child(when(
            move || billing_open.get(),
            move || {
                let target_id = save_id.clone();
                let on_save = move || {
                    if store.cli_busy.get_untracked() {
                        return;
                    }
                    let secret = billing_draft.get_untracked();
                    if secret.trim().is_empty() || secret.trim().contains(['\r', '\n']) {
                        store.toast.set(Some((
                            "Enter a single-line read-only Admin billing key.".into(),
                            false,
                        )));
                        return;
                    }
                    billing_draft.set(String::new());
                    billing_open.set(false);
                    store.set_billing_key(target_id.clone(), secret);
                };
                column()
                    .gap(px(8.0))
                    .child(text_field(
                        "Paste read-only Admin billing key (stdin only)",
                        billing_draft,
                        true,
                    ))
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(view().flex_1())
                            .child(button_sized("Cancel", Tone::Quiet, BtnSize::Xs, move || {
                                billing_draft.set(String::new());
                                billing_open.set(false);
                            }))
                            .child(button_sized("Save key", Tone::Primary, BtnSize::Xs, on_save)),
                    )
            },
        ))
}

/// Resolved active-account (or active pool candidate) quota presentation for
/// Inspector › Usage.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct InspectorQuotaView {
    pub account_id: String,
    pub via_pool: Option<String>,
    pub card: QuotaCardModel,
}

fn quota_captured_at(quota: &Value) -> Option<i64> {
    let body = quota.get("quota").unwrap_or(quota);
    body.get("captured_at_unix")
        .and_then(Value::as_i64)
        .filter(|&ts| ts > 0)
}

fn resolve_pool_candidate_from_overview(
    routing: Option<&RoutingOverview>,
    pool_id: &str,
) -> Option<String> {
    routing?
        .pools
        .iter()
        .find(|p| p["id"].as_str() == Some(pool_id))
        .and_then(|p| p["candidates"].as_array())
        .and_then(|cs| cs.first())
        .and_then(|c| c["account"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Resolves the focused session's active account (or active pool candidate) and
/// merges live `/mnt/llm` quota with cached `RoutingOverview` by freshest
/// `captured_at_unix`.
pub(crate) fn resolve_inspector_quota(
    snap: &Snapshot,
    tile_override: Option<&Selection>,
    routing: Option<&RoutingOverview>,
    now_unix: i64,
) -> Option<InspectorQuotaView> {
    let effective_override = if snap.activity == crate::model::Activity::Running
        && (snap.active_account_quota.is_some() || snap.active_model.is_some())
    {
        None
    } else {
        tile_override
    };
    let (account_id, via_pool) = if let Some(sel) = effective_override {
        if let Some(pool_id) = sel.target.strip_prefix("pools/") {
            let candidate = snap
                .pool_statuses
                .iter()
                .find(|p| p.pool == pool_id || p.pool == sel.target)
                .and_then(crate::model::PoolLiveStatus::effective_account)
                .map(str::to_string)
                .or_else(|| resolve_pool_candidate_from_overview(routing, pool_id))?;
            (candidate, Some(pool_id.to_string()))
        } else if let Some((acc, _)) = sel.target.split_once("::") {
            (acc.to_string(), None)
        } else {
            return None;
        }
    } else if let Some(live) = &snap.active_account_quota {
        (live.account_id.clone(), live.pool.clone())
    } else if let Some(resolved) = resolve_active_account(
        snap.activity,
        snap.active_model.as_ref(),
        snap.next_model.as_ref(),
        snap.last_generation.as_ref(),
        &snap.pool_statuses,
    ) {
        resolved
    } else {
        let binding = snap
            .next_model
            .as_ref()
            .or(snap.active_model.as_ref())
            .filter(|b| b.provider == "pool")?;
        let pool_id = binding.profile.trim().trim_start_matches("pools/");
        let candidate = resolve_pool_candidate_from_overview(routing, pool_id)?;
        (candidate, Some(pool_id.to_string()))
    };

    let live = snap
        .active_account_quota
        .as_ref()
        .filter(|q| q.account_id == account_id);
    let cached_account = routing.and_then(|r| {
        r.accounts
            .iter()
            .find(|a| a["id"].as_str() == Some(account_id.as_str()))
    });

    let live_ts = live.and_then(|l| quota_captured_at(&l.quota));
    let cached_ts = cached_account.and_then(|a| quota_captured_at(&a["quota"]));

    let prefer_cached = match (live, cached_account) {
        (None, Some(_)) => true,
        (Some(_), Some(_)) => match (cached_ts, live_ts) {
            (Some(c), Some(l)) => c > l,
            (Some(_), None) => true,
            _ => false,
        },
        _ => false,
    };

    let card = if prefer_cached {
        let acc = cached_account?;
        QuotaCardModel::from_account_json(acc, now_unix)
    } else if let Some(live_q) = live {
        let cached_console = cached_account
            .and_then(|a| {
                a["quota"]["meta"]["console_url"]
                    .as_str()
                    .or_else(|| a["console_url"].as_str())
            })
            .and_then(validate_https_console_url);
        let cooldown = live_q
            .cooldown
            .as_ref()
            .or_else(|| cached_account.map(|a| &a["cooldown"]))
            .unwrap_or(&Value::Null);
        let has_billing = cached_account
            .and_then(|a| a["has_billing_key"].as_bool())
            .unwrap_or(false);
        let supports_billing = cached_account
            .and_then(|a| a["supports_billing_key"].as_bool())
            .unwrap_or(false);
        QuotaCardModel::from_parts(
            account_id.clone(),
            &live_q.quota,
            cooldown,
            cached_console.as_deref(),
            has_billing,
            supports_billing,
            now_unix,
        )
    } else {
        QuotaCardModel::from_parts(
            account_id.clone(),
            &Value::Null,
            &Value::Null,
            None,
            false,
            false,
            now_unix,
        )
    };

    Some(InspectorQuotaView {
        account_id,
        via_pool,
        card,
    })
}

/// Compact active-account (or active pool candidate) quota block rendered inside
/// Inspector › Usage right under `Model & routing`.
pub(super) fn render_inspector_active_quota(
    store: Store,
    inst: &crate::state::Instance,
    tile_override: Option<&Selection>,
) -> View {
    let routing = store.routing.get();
    let now_unix = chrono::Utc::now().timestamp();
    let Some(info) = resolve_inspector_quota(&inst.snap, tile_override, routing.as_ref(), now_unix)
    else {
        return view();
    };
    let card = info.card;
    let refresh_id = info.account_id.clone();
    let busy_id = info.account_id.clone();

    let mut title_row = row()
        .gap(px(6.0))
        .flex_wrap()
        .child(mono_small(account_name(&info.account_id)).text_color(ink::text));
    if let Some(pool) = &info.via_pool {
        title_row = title_row.child(tag(format!("via {}", pool_label(pool))));
    }
    if let Some(plan) = &card.plan {
        title_row = title_row.child(tag(plan.clone()));
    }

    let mut meta_parts = Vec::new();
    if let Some(src) = card.source_label {
        meta_parts.push(src.to_string());
    }
    if let Some(fresh) = &card.freshness {
        meta_parts.push(fresh.clone());
    }

    let mut col = column()
        .gap(px(6.0))
        .pt(px(4.0))
        .child(hairline())
        .child(
            row()
                .gap(px(6.0))
                .child(small("Active account quota").font_weight(FontWeight::MEDIUM))
                .child(view().flex_1())
                .child(button_sized(
                    move || {
                        if store.quota_refresh.is_refreshing_account(&busy_id) {
                            "Refreshing…"
                        } else {
                            "Refresh"
                        }
                    },
                    Tone::Quiet,
                    BtnSize::Xs,
                    move || store.force_refresh_quotas(Some(refresh_id.clone())),
                )),
        )
        .child(title_row);

    if !meta_parts.is_empty() {
        col = col.child(caption(meta_parts.join(" · ")));
    }
    if let Some(cd) = &card.cooldown_text {
        col = col.child(caption(cd.clone()).text_color(ink::wait));
    }

    for bal in &card.balances {
        col = col.child(
            row()
                .gap(px(8.0))
                .child(caption(bal.label.clone()))
                .child(view().flex_1())
                .child(mono_small(bal.primary_value.clone()).text_color(tone_fg(bal.tone))),
        );
    }

    for win in card.windows.iter().take(2) {
        col = col.child(render_window_row(win));
    }

    if !card.reported_spend.is_empty() {
        let spend_line = card
            .reported_spend
            .iter()
            .take(2)
            .map(|s| format!("{} {}", s.label, s.value))
            .collect::<Vec<_>>()
            .join(" · ");
        col = col.child(
            row()
                .gap(px(8.0))
                .child(caption("Reported spend"))
                .child(view().flex_1())
                .child(mono_small(spend_line).text_color(ink::text)),
        );
    }

    if card.balances.is_empty() && card.windows.is_empty() && card.reported_spend.is_empty() {
        if let Some(note) = &card.detail_note {
            col = col.child(caption(note.clone()).text_color(tone_muted_fg(card.detail_tone)));
        } else {
            col = col.child(caption("Account quota unavailable or not yet checked."));
        }
    }

    if !card.local_usage.is_empty() {
        let local_line = card
            .local_usage
            .iter()
            .take(2)
            .map(|u| format!("{}: {}", u.label, u.summary))
            .collect::<Vec<_>>()
            .join(" · ");
        col = col.child(
            column()
                .gap(px(1.0))
                .child(caption("Alan local usage"))
                .child(mono_small(local_line).text_color(ink::muted)),
        );
    }

    if let Some(url) = card.console_url {
        col = col.child(
            row().child(
                button_sized_view("Billing console", Tone::Quiet, BtnSize::Xs)
                    .child(symbol_sized(
                        include_str!("../../../assets/iconmcp/arrow-up-right.path"),
                        12.0,
                        ink::muted,
                    ))
                    .on_press(move || crate::update::open_external_url(&url)),
            ),
        );
    }

    col
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ActiveAccountQuota, PoolLiveStatus};
    use alan_agent_protocol::{ReasoningControls, UiModelBinding, UiModelControlSource};
    use serde_json::json;

    const NOW: i64 = 1_767_080_000;

    #[test]
    fn inspector_quota_resolves_live_pool_candidate_and_picks_fresher_snapshot() {
        let snap = Snapshot {
            next_model: Some(UiModelBinding {
                provider: "pool".into(),
                profile: "coding".into(),
                model: String::new(),
                reasoning: ReasoningControls::default(),
                control_source: UiModelControlSource::AgentConfig,
            }),
            pool_statuses: vec![PoolLiveStatus {
                pool: "coding".into(),
                strategy: "ordered".into(),
                pin: None,
                sticky: Some("openrouter-main".into()),
                primary_account: Some("deepseek-main".into()),
                eligible: 2,
                total: 2,
                cooling: vec![],
            }],
            active_account_quota: Some(ActiveAccountQuota {
                account_id: "openrouter-main".into(),
                pool: Some("coding".into()),
                quota: json!({
                    "preset": "openrouter",
                    "captured_at_unix": NOW - 30,
                    "availability": "reported",
                    "source": "active_api",
                    "balance": { "kind": "reported", "amount": 42.5, "currency": "USD" },
                    "windows": []
                }),
                cooldown: None,
            }),
            ..Default::default()
        };

        let older_routing = RoutingOverview {
            accounts: vec![json!({
                "id": "openrouter-main",
                "provider": "openrouter",
                "quota": {
                    "preset": "openrouter",
                    "captured_at_unix": NOW - 180,
                    "availability": "reported",
                    "source": "active_api",
                    "balance": { "kind": "reported", "amount": 50.0, "currency": "USD" },
                    "windows": []
                }
            })],
            pools: vec![],
            roles: vec![],
        };

        // Live /mnt/llm snapshot is fresher than cached routing.
        let view = resolve_inspector_quota(&snap, None, Some(&older_routing), NOW)
            .expect("inspector quota");
        assert_eq!(view.account_id, "openrouter-main");
        assert_eq!(view.via_pool.as_deref(), Some("coding"));
        assert_eq!(view.card.balances[0].primary_value, "$42.50 left");

        // Manual refresh updates cached routing with a newer timestamp -> wins immediately.
        let newer_routing = RoutingOverview {
            accounts: vec![json!({
                "id": "openrouter-main",
                "provider": "openrouter",
                "quota": {
                    "preset": "openrouter",
                    "captured_at_unix": NOW - 2,
                    "availability": "reported",
                    "source": "active_api",
                    "balance": { "kind": "reported", "amount": 41.2, "currency": "USD" },
                    "windows": []
                }
            })],
            pools: vec![],
            roles: vec![],
        };
        let refreshed = resolve_inspector_quota(&snap, None, Some(&newer_routing), NOW)
            .expect("refreshed quota");
        assert_eq!(refreshed.card.balances[0].primary_value, "$41.20 left");

        // Per-chat tile override switches active account resolution cleanly.
        let override_sel = Selection {
            target: "deepseek-main::deepseek-chat".into(),
            effort: None,
        };
        let deepseek_routing = RoutingOverview {
            accounts: vec![json!({
                "id": "deepseek-main",
                "provider": "openai_chat_completions_compatible",
                "quota": {
                    "preset": "deepseek",
                    "captured_at_unix": NOW - 10,
                    "availability": "reported",
                    "source": "active_api",
                    "balance": { "kind": "reported", "amount": 110.0, "currency": "CNY" },
                    "balances": [
                        { "scope": "account", "currency": "CNY", "remaining": 110.0 },
                        { "scope": "account", "currency": "USD", "remaining": 5.0 }
                    ],
                    "windows": []
                }
            })],
            pools: vec![],
            roles: vec![],
        };
        let overridden =
            resolve_inspector_quota(&snap, Some(&override_sel), Some(&deepseek_routing), NOW)
                .expect("overridden quota");
        assert_eq!(overridden.account_id, "deepseek-main");
        assert!(overridden.via_pool.is_none());
        assert_eq!(
            overridden.card.brief.as_deref(),
            Some("¥110.00 CNY · $5.00 USD")
        );

        // Pool tile override must follow eligible routing order (`primary_account`) rather than
        // a cooling or disabled pinned/sticky account.
        let mut cooling_pin_snap = snap;
        cooling_pin_snap.pool_statuses[0].pin = Some("cooling-pin".into());
        cooling_pin_snap.pool_statuses[0].sticky = Some("cooling-sticky".into());
        cooling_pin_snap.pool_statuses[0].primary_account = Some("deepseek-main".into());
        let pool_override = Selection {
            target: "pools/coding".into(),
            effort: None,
        };
        let resolved_pool = resolve_inspector_quota(
            &cooling_pin_snap,
            Some(&pool_override),
            Some(&deepseek_routing),
            NOW,
        )
        .expect("pool override quota");
        assert_eq!(resolved_pool.account_id, "deepseek-main");
        assert_eq!(resolved_pool.via_pool.as_deref(), Some("coding"));

        // While a turn is running, a pending next-turn tile override must not replace
        // the actively running account's quota or Refresh target.
        let mut running_snap = cooling_pin_snap;
        running_snap.activity = crate::model::Activity::Running;
        let during_run = resolve_inspector_quota(
            &running_snap,
            Some(&override_sel),
            Some(&deepseek_routing),
            NOW,
        )
        .expect("running account quota");
        assert_eq!(during_run.account_id, "openrouter-main");
        assert_eq!(during_run.via_pool.as_deref(), Some("coding"));
    }

    #[test]
    fn detail_card_and_inspector_quota_views_render_headlessly() {
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let openai = json!({
                "id": "openai-main",
                "provider": "openai_responses",
                "preset": "openai",
                "supports_billing_key": true,
                "has_billing_key": false,
                "quota": {
                    "preset": "openai",
                    "captured_at_unix": NOW - 30,
                    "availability": "unknown",
                    "source": "unsupported",
                    "balance": { "kind": "unknown" },
                    "windows": [
                        {
                            "id": "5h",
                            "label": "5-hour rolling",
                            "unit": "percent",
                            "limit": 100.0,
                            "used": 60.0,
                            "remaining": 40.0,
                            "window_secs": 18000,
                            "resets_at_unix": NOW + 9000,
                            "source": "passive_headers"
                        }
                    ],
                    "meta": {
                        "detail_code": "passive_headers_only",
                        "console_url": "https://platform.openai.com/usage"
                    },
                    "local_usage": {
                        "updated_at_unix": NOW - 10,
                        "today": { "requests": 4, "input_tokens": 50000, "output_tokens": 10000, "cached_tokens": 0 },
                        "last_7d": { "requests": 4, "input_tokens": 50000, "output_tokens": 10000, "cached_tokens": 0 },
                        "last_30d": { "requests": 4, "input_tokens": 50000, "output_tokens": 10000, "cached_tokens": 0 }
                    }
                }
            });
            let open = signal(false);
            let draft = signal(String::new());
            let _detail = render_detail_card(store, &openai, open, draft);

            let mut inst =
                crate::agent_bridge::tests::mock_live_instance("boot", "/agent/1", "/agent/1");
            inst.snap.active_account_quota = Some(ActiveAccountQuota {
                account_id: "openai-main".into(),
                pool: None,
                quota: openai["quota"].clone(),
                cooldown: None,
            });
            let _inspector = render_inspector_active_quota(store, &inst, None);
        });
    }
}
