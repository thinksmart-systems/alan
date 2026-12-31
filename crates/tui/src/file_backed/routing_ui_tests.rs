use alan_agent_protocol::{
    ReasoningControls, UiModelBinding, UiModelControlSource, UiModelSnapshot,
};
use serde_json::json;

use super::{RoutingProjection, RoutingSnapshot, cooldown_summary, quota_summary};
use crate::file_backed::FileBackedApp;
use crate::file_backed::status_panel;

fn app_with_model() -> FileBackedApp {
    let mut app = FileBackedApp::new("/agent/1".into());
    let binding = UiModelBinding {
        profile: "acc1".into(),
        provider: "openai".into(),
        model: "gpt-5.4".into(),
        reasoning: ReasoningControls { effort: None },
        control_source: UiModelControlSource::AgentConfig,
    };
    app.model.apply(
        "/agent/1",
        Some(UiModelSnapshot {
            known: true,
            process_path: "/proc/1".into(),
            publication_version: 1,
            selected_next: Some(binding.clone()),
            active: Some(binding),
            ..Default::default()
        }),
    );
    app
}

fn routing(account: &str) -> RoutingSnapshot {
    RoutingSnapshot {
        account: Some(account.into()),
        model: Some("gpt-5.4".into()),
        pool: Some("coding".into()),
        active_quota_account: Some(account.into()),
        quota: Some("quota 5h 42%".into()),
        quota_tone: super::QuotaTone::Neutral,
        quota_raw: None,
        cooldown: Some("cool 30s".into()),
        pin: Some("acc1".into()),
        cooling: 1,
        actual_account: Some("acc2".into()),
        actual_model: Some("gpt-5.4".into()),
        actual_pool: None,
        fallback_from: None,
        fallback_reason: None,
    }
}

#[test]
fn routing_projection_is_owner_scoped() {
    let mut projection = RoutingProjection::default();
    projection.apply("/agent/1", Some(routing("acc1")));
    assert_eq!(projection.known().unwrap().account.as_deref(), Some("acc1"));
    projection.apply("/agent/2", None);
    assert!(projection.known().is_none());
}

#[test]
fn status_bar_shows_pool_account_quota_and_cooldown() {
    let mut app = app_with_model();
    app.routing.apply("/agent/1", Some(routing("acc1")));
    let row = crate::file_backed::status_bar::row1_line(&app, 200).to_string();
    assert!(row.contains("acc1/gpt-5.4"), "{row}");
    assert!(row.contains("pool coding"), "{row}");
    assert!(row.contains("quota 5h 42%"), "{row}");
    assert!(row.contains("cool 30s"), "{row}");
}

#[test]
fn status_panel_shows_active_routing_and_actual_provenance() {
    let mut app = app_with_model();
    app.routing.apply("/agent/1", Some(routing("acc1")));
    let text = status_panel::build_rows(&app)
        .into_iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("Connection & Model"), "{text}");
    assert!(
        text.contains("routing     pool coding · acc1 · gpt-5.4 · pin acc1"),
        "{text}"
    );
    assert!(
        text.contains("quota       5h 42% · cool 30s · 1 cooling"),
        "{text}"
    );
    assert!(text.contains("actual acc2 / gpt-5.4"), "{text}");
}

#[test]
fn quota_and_cooldown_summaries_are_honest() {
    let unknown = json!({"quota": {"availability": "unknown", "windows": []}});
    assert_eq!(quota_summary(&unknown), "quota unknown");
    let percent = json!({
        "quota": {
            "availability": "reported",
            "windows": [{"id": "5h", "unit": "percent", "remaining": 42.0}]
        }
    });
    assert_eq!(quota_summary(&percent), "quota 5h 42%");
    let inactive = json!({"cooldown": {"active": false}});
    assert_eq!(cooldown_summary(&inactive), "cool none");
    let active = json!({"cooldown": {"active": true, "remaining_secs": 30}});
    assert_eq!(cooldown_summary(&active), "cool 30s");
}

#[test]
fn routing_suffix_omits_empty_fields() {
    let mut snapshot = routing("acc1");
    snapshot.pool = None;
    snapshot.cooldown = Some("cool none".into());
    assert_eq!(snapshot.bar_suffix().as_deref(), Some("quota 5h 42%"));
    let empty = RoutingSnapshot::default();
    assert!(empty.bar_suffix().is_none());
    assert!(empty.provenance_line().is_none());
}

#[tokio::test]
async fn routing_projection_reads_generation_evidence_only() {
    use alan_agent_protocol::{UiGenerationProvenance, UiSystem1Snapshot};
    use alan_ap::{InProcessTransport, reference::MemFs};
    let shell =
        alan_shell::Shell::new(InProcessTransport::new(std::sync::Arc::new(MemFs::empty())));
    let mut app = app_with_model();
    let mut model = app.model.known().unwrap().clone();
    app.system1.apply(
        "/agent/1",
        Some(UiSystem1Snapshot {
            actual_account: Some("reviewer-only".into()),
            actual_model: Some("review-model".into()),
            ..UiSystem1Snapshot::empty()
        }),
    );
    let snapshot = super::read_routing_for_model(&shell, &model).await.unwrap();
    assert!(snapshot.provenance_line().is_none());
    model.last_generation = Some(UiGenerationProvenance {
        actual_account: "generation-account".into(),
        actual_model: "generation-model".into(),
        ..Default::default()
    });
    let snapshot = super::read_routing_for_model(&shell, &model).await.unwrap();
    assert_eq!(
        snapshot.provenance_line().as_deref(),
        Some("actual generation-account / generation-model")
    );
    model.last_generation = Some(UiGenerationProvenance {
        actual_account: "backup".into(),
        actual_model: "gpt-6".into(),
        requested_pool: Some("coding".into()),
        fallback_from_account: Some("primary".into()),
        fallback_from_model: Some("gpt-5".into()),
        fallback_reason: Some("rate_limited".into()),
    });
    let fallback_snap = super::read_routing_for_model(&shell, &model).await.unwrap();
    assert_eq!(
        fallback_snap.provenance_line().as_deref(),
        Some("actual backup / gpt-6 via pool coding (fallback from primary: rate_limited)")
    );
}

#[test]
fn reported_balance_and_windows_keep_amounts_and_units() {
    let body = |currency| {
        json!({
            "balance": {"kind": "reported", "amount": 12.34, "currency": currency},
            "windows": [{"id": "1d", "unit": "tokens", "limit": 1000, "used": 500}],
        })
    };
    assert_eq!(quota_summary(&body("USD")), "quota $12.34 / 1d 500t");
    assert_eq!(quota_summary(&body("EUR")), "quota 12.34 EUR / 1d 500t");
    assert_eq!(
        quota_summary(&json!({"balance": {"kind": "reported", "amount": 0.0, "currency": "USD"}})),
        "quota $0.00"
    );
    assert_eq!(
        quota_summary(&json!({"balance": {"kind": "unknown"}})),
        "quota unknown"
    );
}

#[test]
fn status_bar_omits_unknown_quota_while_status_panel_keeps_it() {
    let mut app = app_with_model();
    let mut snapshot = routing("acc1");
    snapshot.quota = Some("quota unknown".into());
    assert_eq!(
        snapshot.bar_suffix().as_deref(),
        Some("pool coding · cool 30s")
    );
    app.routing.apply("/agent/1", Some(snapshot));
    let row = crate::file_backed::status_bar::row1_line(&app, 200).to_string();
    assert!(!row.contains("quota unknown"), "{row}");
    assert!(
        status_panel::build_rows(&app)
            .iter()
            .any(|line| line.to_string().contains("quota       unknown"))
    );
    app.handle_command("/status");
    assert!(app.notice.unwrap().contains("quota unknown"));
}

#[tokio::test]
async fn pool_binding_resolves_active_candidate_quota_and_respects_priority() {
    use alan_ap::{InProcessTransport, reference::MemFs};
    use alan_kernel::{Access, MountFs, Namespace};
    use std::sync::Arc;

    let mount_fs = Arc::new(MountFs::new(Namespace::new()));
    let live = mount_fs.live_namespace();
    let now = super::super::quota_view::unix_now();
    let resets_at = now + 2 * 3_600 + 14 * 60;

    // Pool status: pin = acc1 (cooling), sticky = acc2 (healthy), order = [acc2, acc3]
    let pool_status = serde_json::to_vec(&json!({
        "version": 1,
        "pool": "coding",
        "strategy": "quota_aware",
        "pin": "acc1",
        "sticky": "acc2",
        "order": [
            {"account": "acc2", "model": "gpt-5.4"},
            {"account": "acc3", "model": "gpt-5.4"}
        ],
        "candidates": [
            {"account": "acc1", "model": "gpt-5.4", "enabled": true, "cooling": true},
            {"account": "acc2", "model": "gpt-5.4", "enabled": true, "cooling": false},
            {"account": "acc3", "model": "gpt-5.4", "enabled": true, "cooling": false}
        ]
    }))
    .unwrap();
    live.mount(
        "/mnt/llm/pools/coding",
        InProcessTransport::new(Arc::new(MemFs::with_read_only_file("status", pool_status))),
        Access::ReadOnly,
    );

    let acc2_quota = serde_json::to_vec(&json!({
        "preset": "openrouter",
        "captured_at_unix": now - 120,
        "availability": "reported",
        "source": "active_api",
        "balance": {"kind": "reported", "amount": 42.5, "currency": "USD"},
        "balances": [
            {"scope": "account", "currency": "USD", "remaining": 42.5, "limit": 100.0, "used": 57.5}
        ],
        "windows": [
            {
                "id": "5h",
                "unit": "percent",
                "limit": 100.0,
                "used": 35.0,
                "remaining": 65.0,
                "window_secs": 18000,
                "resets_at_unix": resets_at
            }
        ],
        "reported_spend": {"currency": "USD", "daily": 1.25, "monthly": 24.10},
        "meta": {"plan": "pro", "console_url": "https://openrouter.ai/settings/credits"},
        "local_usage": {
            "updated_at_unix": now,
            "today": {"requests": 12, "input_tokens": 48000, "output_tokens": 9200, "cached_tokens": 0, "known_cost_usd": 0.14},
            "last_7d": {"requests": 94, "input_tokens": 390000, "output_tokens": 71000, "cached_tokens": 0, "known_cost_usd": 1.12},
            "last_30d": {"requests": 310, "input_tokens": 1250000, "output_tokens": 230000, "cached_tokens": 0, "known_cost_usd": 3.85}
        }
    }))
    .unwrap();
    live.mount(
        "/mnt/llm/accounts/acc2",
        InProcessTransport::new(Arc::new(MemFs::with_read_only_file("quota", acc2_quota))),
        Access::ReadOnly,
    );

    let shell = alan_shell::Shell::new(InProcessTransport::new(mount_fs));
    let pool_binding = UiModelBinding {
        profile: "coding".into(),
        provider: "pool".into(),
        model: "gpt-5.4".into(),
        reasoning: ReasoningControls { effort: None },
        control_source: UiModelControlSource::AgentConfig,
    };
    let model = UiModelSnapshot {
        known: true,
        process_path: "/proc/1".into(),
        publication_version: 1,
        selected_next: Some(pool_binding.clone()),
        active: Some(pool_binding),
        ..Default::default()
    };

    let snapshot = super::read_routing_for_model(&shell, &model).await.unwrap();
    assert_eq!(snapshot.pool.as_deref(), Some("coding"));
    assert_eq!(snapshot.active_quota_account.as_deref(), Some("acc2"));
    assert_eq!(snapshot.cooling, 1);
    assert_eq!(snapshot.quota.as_deref(), Some("quota $42.50 / 5h 65%"));
    assert_eq!(snapshot.quota_tone, super::QuotaTone::Neutral);

    let mut app = app_with_model();
    app.routing.apply("/agent/1", Some(snapshot));
    let bar = crate::file_backed::status_bar::row1_line(&app, 180).to_string();
    assert!(bar.contains("pool coding"), "{bar}");
    assert!(bar.contains("quota $42.50 / 5h 65%"), "{bar}");

    // Ctrl+T status panel surfaces rich candidate quota, relative reset, spend, and local usage.
    let panel = status_panel::build_rows(&app)
        .into_iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        panel.contains("acc2 (active candidate for coding)"),
        "{panel}"
    );
    assert!(panel.contains("resets in 2h 14m"), "{panel}");
    assert!(
        !panel.contains(&resets_at.to_string()),
        "raw Unix timestamp must never appear in status panel: {panel}"
    );
    assert!(panel.contains("today $1.25"), "{panel}");
    assert!(panel.contains("local usage"), "{panel}");
    assert!(panel.contains("12 req / 57.2k tok ($0.14)"), "{panel}");
    assert!(
        panel.contains("https://openrouter.ai/settings/credits"),
        "{panel}"
    );
}

#[test]
fn status_bar_applies_semantic_quota_tones_and_yields_quota_before_model_on_narrow_panes() {
    let mut app = app_with_model();
    let theme = app.theme;

    // Warning tone (<25% remaining) renders in wait_style (amber).
    let now = 1_767_080_000;
    let warn_json = json!({
        "availability": "reported",
        "windows": [{"id": "5h", "unit": "percent", "limit": 100.0, "used": 80.0, "remaining": 20.0}]
    });
    assert_eq!(
        super::quota_tone_at(&warn_json, now),
        super::QuotaTone::Warn
    );
    let mut snap = routing("acc1");
    snap.quota = Some(quota_summary(&warn_json));
    snap.quota_tone = super::quota_tone_at(&warn_json, now);
    app.routing.apply("/agent/1", Some(snap));
    let line = crate::file_backed::status_bar::row1_line(&app, 180);
    let quota_span = line
        .spans
        .iter()
        .find(|s| s.content.contains("quota 5h 20%"))
        .expect("warn quota span");
    assert_eq!(quota_span.style, theme.wait_style());

    // Critical tone (<10% remaining or is_available == false) renders in block_style (red).
    let crit_json = json!({
        "availability": "reported",
        "windows": [{"id": "5h", "unit": "percent", "limit": 100.0, "used": 95.0, "remaining": 5.0}]
    });
    assert_eq!(
        super::quota_tone_at(&crit_json, now),
        super::QuotaTone::Critical
    );
    let unavail_json = json!({
        "availability": "reported",
        "balance": {"kind": "reported", "amount": 5.0, "currency": "USD"},
        "meta": {"is_available": false}
    });
    assert_eq!(
        super::quota_tone_at(&unavail_json, now),
        super::QuotaTone::Critical
    );
    let mut crit_snap = routing("acc1");
    crit_snap.quota = Some(quota_summary(&crit_json));
    crit_snap.quota_tone = super::QuotaTone::Critical;
    app.routing.apply("/agent/1", Some(crit_snap));
    let crit_line = crate::file_backed::status_bar::row1_line(&app, 180);
    let crit_span = crit_line
        .spans
        .iter()
        .find(|s| s.content.contains("quota 5h 5%"))
        .expect("critical quota span");
    assert_eq!(crit_span.style, theme.block_style());

    // Fast burn pace (>20% ahead of linear window elapsed fraction) triggers Warn even at 60% left.
    let fast_pace = json!({
        "availability": "reported",
        "windows": [{
            "id": "5h",
            "unit": "percent",
            "limit": 100.0,
            "used": 40.0,
            "remaining": 60.0,
            "window_secs": 18000,
            "resets_at_unix": now + 17_100
        }]
    });
    assert_eq!(
        super::quota_tone_at(&fast_pace, now),
        super::QuotaTone::Warn
    );

    // Narrow viewport yields quota/pool suffix BEFORE model identity (`gpt-5.4` stays intact).
    let narrow = crate::file_backed::status_bar::row1_line(&app, 36).to_string();
    assert!(
        narrow.contains("gpt-5.4"),
        "model must stay intact: {narrow}"
    );
    assert!(
        !narrow.contains("quota 5h 5%"),
        "quota suffix must yield before model identity: {narrow}"
    );

    // Dumb terminal sanitizes non-ASCII currency glyphs (`¥`) to ASCII.
    let cny_json = json!({
        "availability": "reported",
        "balance": {"kind": "reported", "amount": 110.0, "currency": "CNY"}
    });
    let mut cny_snap = routing("acc1");
    cny_snap.quota = Some(quota_summary(&cny_json));
    app.routing.apply("/agent/1", Some(cny_snap));
    app.theme = crate::theme::Theme::dumb();
    let dumb_row = crate::file_backed::status_bar::row1_line(&app, 180).to_string();
    assert!(dumb_row.is_ascii(), "dumb row must stay ASCII: {dumb_row}");
    assert!(dumb_row.contains("CNY 110.00"), "{dumb_row}");
}

#[test]
fn quota_summary_maps_phase1_passive_and_active_window_ids_compactly() {
    let codex = json!({
        "availability": "reported",
        "windows": [
            {"id": "codex_primary", "unit": "percent", "remaining": 65.0, "window_secs": 18000},
            {"id": "codex_secondary", "unit": "percent", "remaining": 82.0, "window_secs": 604800}
        ]
    });
    assert_eq!(quota_summary(&codex), "quota 5h 65% / 7d 82%");

    let anthropic = json!({
        "availability": "reported",
        "windows": [
            {"id": "anthropic_5h", "unit": "percent", "remaining": 58.0},
            {"id": "anthropic_7d", "unit": "percent", "remaining": 90.0},
            {"id": "free_model_daily_requests", "unit": "requests", "remaining": 45.0}
        ]
    });
    assert_eq!(
        quota_summary(&anthropic),
        "quota 5h 58% / 7d 90% / free/day 45r"
    );
}

#[test]
fn expired_passive_windows_are_filtered_and_chatgpt_workplace_code_is_critical() {
    let now = 1_767_080_000;
    let expired_passive = json!({
        "availability": "reported",
        "source": "passive_headers",
        "windows": [
            {
                "id": "requests",
                "unit": "requests",
                "limit": 100.0,
                "remaining": 0.0,
                "resets_at_unix": now - 10,
                "source": "passive_headers"
            },
            {
                "id": "5h",
                "unit": "percent",
                "limit": 100.0,
                "remaining": 70.0,
                "resets_at_unix": now - 10,
                "source": "active_api"
            }
        ]
    });
    assert_eq!(
        super::quota_tone_at(&expired_passive, now),
        super::QuotaTone::Neutral
    );
    assert_eq!(
        super::quota_summary_at(&expired_passive, now),
        "quota 5h 70%"
    );

    let only_expired_passive = json!({
        "availability": "reported",
        "source": "passive_headers",
        "windows": [{
            "id": "requests",
            "unit": "requests",
            "limit": 100.0,
            "remaining": 0.0,
            "resets_at_unix": now - 5,
            "source": "passive_headers"
        }]
    });
    assert_eq!(
        super::quota_tone_at(&only_expired_passive, now),
        super::QuotaTone::Neutral
    );
    assert_eq!(
        super::quota_summary_at(&only_expired_passive, now),
        "quota remaining unknown"
    );

    let workplace_limit = json!({
        "availability": "unknown",
        "meta": {
            "detail_code": "subscription_sharing_workplace_individual_usage_limit_exceeded"
        }
    });
    assert_eq!(
        super::quota_tone_at(&workplace_limit, now),
        super::QuotaTone::Critical
    );
    let account = super::RoutingAccount {
        id: "chatgpt-work".into(),
        provider: "chatgpt".into(),
        quota: Some(workplace_limit),
        ..Default::default()
    };
    let detail = super::super::quota_view::account_detail_lines(&account, now, false).join("\n");
    assert!(
        detail.contains("ChatGPT subscription usage limit reached"),
        "{detail}"
    );
}

#[test]
fn expanded_account_detail_scrolls_to_reveal_trailing_rows_on_short_terminals() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{Terminal, backend::TestBackend};

    let render = |app: &FileBackedApp, width: u16, height: u16| -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| super::super::routing_flow::draw(frame, app))
            .unwrap();
        let buf = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let now = super::super::quota_view::unix_now();
    let overview = super::RoutingOverview {
        accounts: vec![super::RoutingAccount {
            id: "openrouter-main".into(),
            provider: "openrouter".into(),
            model: Some("anthropic/claude-sonnet-4".into()),
            models: vec!["anthropic/claude-sonnet-4".into()],
            calibrated: false,
            has_billing_key: true,
            quota: Some(json!({
                "preset": "openrouter",
                "captured_at_unix": now - 60,
                "availability": "reported",
                "source": "active_api",
                "balance": {"kind": "reported", "amount": 42.5, "currency": "USD"},
                "balances": [
                    {"scope": "account", "currency": "USD", "remaining": 42.5, "limit": 100.0, "used": 57.5},
                    {"scope": "api_key", "currency": "USD", "remaining": 15.0, "limit": 20.0, "used": 5.0}
                ],
                "windows": [
                    {"id": "5h", "label": "5-hour rolling", "unit": "percent", "limit": 100.0, "used": 35.0, "remaining": 65.0, "window_secs": 18000, "resets_at_unix": now + 3600},
                    {"id": "7d", "label": "7-day rolling", "unit": "percent", "limit": 100.0, "used": 20.0, "remaining": 80.0, "window_secs": 604800, "resets_at_unix": now + 86400}
                ],
                "reported_spend": {"currency": "USD", "daily": 1.25, "weekly": 8.40, "monthly": 24.10},
                "meta": {
                    "plan": "pro",
                    "console_url": "https://openrouter.ai/settings/credits"
                },
                "local_usage": {
                    "updated_at_unix": now,
                    "today": {"requests": 12, "input_tokens": 48000, "output_tokens": 9200, "cached_tokens": 0, "known_cost_usd": 0.14},
                    "last_7d": {"requests": 94, "input_tokens": 390000, "output_tokens": 71000, "cached_tokens": 0},
                    "last_30d": {"requests": 310, "input_tokens": 1250000, "output_tokens": 230000, "cached_tokens": 0}
                }
            })),
            cooldown: Some(json!({"active": false})),
        }],
        ..Default::default()
    };

    let mut app = FileBackedApp::new("/agent/1".into());
    app.routing_flow.available = true;
    app.handle_command("/routing");
    assert!(app.routing_flow.apply(
        1,
        Ok(super::RoutingResult {
            overview,
            notice: None,
        }),
    ));
    // Open the Account detail page.
    app.routing_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

    let top_screen = render(&app, 80, 10);
    assert!(
        top_screen.contains("details 1-"),
        "overflowing details must show scroll range indicator:\n{top_screen}"
    );
    assert!(
        !top_screen.contains("https://openrouter.ai/settings/credits"),
        "console URL should initially be below the fold on 10-row terminal:\n{top_screen}"
    );

    // Scroll down with PageDown/j until trailing console & cooldown rows are visible.
    for _ in 0..4 {
        app.routing_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
        let _ = render(&app, 80, 10);
    }
    let bottom_screen = render(&app, 80, 10);
    assert!(
        bottom_screen.contains("https://openrouter.ai/settings/credits"),
        "scrolling down must reveal console URL:\n{bottom_screen}"
    );
    assert!(
        bottom_screen.contains("Cooldown"),
        "scrolling down must reveal trailing cooldown row:\n{bottom_screen}"
    );

    // Scroll back up to the top with PageUp.
    for _ in 0..4 {
        app.routing_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE));
        let _ = render(&app, 80, 10);
    }
    let top_again = render(&app, 80, 10);
    assert!(
        top_again.contains("details 1-"),
        "scrolling back up must return to top:\n{top_again}"
    );
}

#[test]
fn opencode_go_zero_fallback_wallet_stays_neutral_and_leads_with_windows() {
    let now = 1_767_080_000;
    let opencode_go = json!({
        "preset": "opencode_go",
        "captured_at_unix": now - 15,
        "availability": "reported",
        "source": "active_api",
        "balance": {"kind": "reported", "amount": 0.0, "currency": "USD"},
        "balances": [
            {"scope": "account", "currency": "USD", "remaining": 0.0}
        ],
        "windows": [
            {
                "id": "rolling",
                "label": "Rolling 5h",
                "unit": "percent",
                "limit": 100.0,
                "used": 0.0,
                "remaining": 100.0,
                "window_secs": 18000,
                "resets_at_unix": now + 4 * 3_600 + 59 * 60,
                "source": "active_api"
            },
            {
                "id": "weekly",
                "label": "Weekly",
                "unit": "percent",
                "limit": 100.0,
                "used": 1.0,
                "remaining": 99.0,
                "window_secs": 604800,
                "resets_at_unix": now + 3 * 86_400 + 21 * 3_600,
                "source": "active_api"
            },
            {
                "id": "monthly",
                "label": "Monthly",
                "unit": "percent",
                "limit": 100.0,
                "used": 0.0,
                "remaining": 100.0,
                "window_secs": 2592000,
                "resets_at_unix": now + 10 * 86_400 + 23 * 3_600,
                "source": "active_api"
            }
        ],
        "meta": {"console_url": "https://opencode.ai/console"}
    });

    // Healthy subscription windows keep tone Neutral and lead compact summaries (no leading $0.00).
    assert_eq!(
        super::quota_tone_at(&opencode_go, now),
        super::QuotaTone::Neutral
    );
    assert_eq!(
        super::quota_summary_at(&opencode_go, now),
        "quota 5h 100% / 7d 99% / 30d 100%"
    );

    let account = super::RoutingAccount {
        id: "opencode_go-main".into(),
        provider: "opencode_go".into(),
        model: Some("kimi-k2.5".into()),
        quota: Some(opencode_go.clone()),
        cooldown: Some(json!({"active": false})),
        ..Default::default()
    };
    let list_label = super::super::quota_view::account_list_quota_label(&account, now);
    assert!(
        list_label.starts_with("quota 5h 100% / 7d 99% / 30d 100%"),
        "list summary must lead with active windows"
    );
    assert!(
        list_label.contains("resets in 4h 59m"),
        "list summary must include primary reset countdown"
    );
    assert!(
        !list_label.contains("$0.00"),
        "list summary must omit empty fallback wallet"
    );

    // Detail views keep showing $0.00 USD neutrally alongside the windows.
    let detail = super::super::quota_view::account_detail_lines(&account, now, false).join("\n");
    assert!(detail.contains("Balance (account)  $0.00 USD"), "{detail}");
    assert!(detail.contains("rolling (Rolling 5h)"), "{detail}");
    assert!(detail.contains("100% left"), "{detail}");
    assert!(detail.contains("99% left"), "{detail}");

    let mut snap = routing("opencode_go-main");
    snap.quota = Some(super::quota_summary_at(&opencode_go, now));
    snap.quota_tone = super::quota_tone_at(&opencode_go, now);
    snap.quota_raw = Some(opencode_go.clone());
    let panel_rows = super::super::quota_view::status_panel_quota_rows(&snap, now, false);
    assert!(
        panel_rows
            .iter()
            .any(|(k, v)| k == "balances" && v.contains("$0.00 USD")),
        "{panel_rows:?}"
    );
    assert!(
        panel_rows
            .iter()
            .any(|(k, v)| k == "windows" && v.contains("5h 100% (resets in 4h 59m)")),
        "{panel_rows:?}"
    );

    // Balance-only $0.00 account (no active windows) STILL triggers Critical and displays $0.00.
    let balance_only_zero = json!({
        "availability": "reported",
        "source": "active_api",
        "balance": {"kind": "reported", "amount": 0.0, "currency": "USD"},
        "windows": []
    });
    assert_eq!(
        super::quota_tone_at(&balance_only_zero, now),
        super::QuotaTone::Critical
    );
    assert_eq!(
        super::quota_summary_at(&balance_only_zero, now),
        "quota $0.00"
    );

    // Passive-header-only windows do NOT suppress Critical on a $0.00 balance.
    let zero_with_passive = json!({
        "availability": "reported",
        "balance": {"kind": "reported", "amount": 0.0, "currency": "USD"},
        "windows": [{
            "id": "requests",
            "unit": "requests",
            "limit": 100.0,
            "remaining": 90.0,
            "resets_at_unix": now + 60,
            "source": "passive_headers"
        }]
    });
    assert_eq!(
        super::quota_tone_at(&zero_with_passive, now),
        super::QuotaTone::Critical
    );
    assert!(
        super::quota_summary_at(&zero_with_passive, now).contains("$0.00"),
        "passive headers must not hide $0.00 balance"
    );

    // Explicit meta.is_available == false STILL triggers Critical and keeps $0.00 visible.
    let mut unavailable = opencode_go.clone();
    unavailable["meta"]["is_available"] = json!(false);
    assert_eq!(
        super::quota_tone_at(&unavailable, now),
        super::QuotaTone::Critical
    );
    assert!(
        super::quota_summary_at(&unavailable, now).starts_with("quota $0.00"),
        "unavailable account must not hide $0.00"
    );

    // Low active window on $0.00 fallback wallet still raises Warn / Critical properly.
    let mut low_window = opencode_go.clone();
    low_window["windows"][0]["used"] = json!(85.0);
    low_window["windows"][0]["remaining"] = json!(15.0);
    assert_eq!(
        super::quota_tone_at(&low_window, now),
        super::QuotaTone::Warn
    );
    let mut crit_window = opencode_go;
    crit_window["windows"][0]["used"] = json!(95.0);
    crit_window["windows"][0]["remaining"] = json!(5.0);
    assert_eq!(
        super::quota_tone_at(&crit_window, now),
        super::QuotaTone::Critical
    );

    // Auxiliary OpenRouter `free_model_daily_requests` must NOT mask a depleted $0.00 balance.
    let openrouter_zero = json!({
        "preset": "openrouter",
        "captured_at_unix": now - 10,
        "availability": "reported",
        "source": "active_api",
        "balance": {"kind": "reported", "amount": 0.0, "currency": "USD"},
        "windows": [
            {"id": "free_model_daily_requests", "unit": "requests", "limit": 1000.0, "remaining": 1000.0, "source": "active_api"}
        ]
    });
    assert_eq!(
        super::quota_tone_at(&openrouter_zero, now),
        super::QuotaTone::Critical
    );
    assert!(
        super::quota_summary_at(&openrouter_zero, now).starts_with("quota $0.00"),
        "{}",
        super::quota_summary_at(&openrouter_zero, now)
    );
}

#[test]
fn commandcode_currency_windows_format_to_two_decimals_in_tui() {
    let now = 1_767_080_000;
    let resets_7d = now + 12 * 3_600 + 12 * 60;
    let commandcode = json!({
        "preset": "commandcode",
        "captured_at_unix": now - 20,
        "availability": "reported",
        "source": "active_api",
        "balance": {"kind": "reported", "amount": 62.74, "currency": "USD"},
        "balances": [
            {"scope": "account", "currency": "USD", "remaining": 62.74, "granted": 0.0, "topped_up": 0.0}
        ],
        "windows": [
            {"id": "5h", "unit": "currency", "limit": 14.0, "used": 0.0, "remaining": 14.0, "source": "active_api"},
            {
                "id": "7d",
                "unit": "currency",
                "limit": 35.0,
                "used": 7.2586825542,
                "remaining": 27.7413174458,
                "resets_at_unix": resets_7d,
                "source": "active_api"
            }
        ],
        "meta": {"console_url": "https://commandcode.ai/billing"}
    });

    assert_eq!(
        super::quota_summary_at(&commandcode, now),
        "quota $62.74 / 5h 14.00 / 7d 27.74"
    );

    let account = super::RoutingAccount {
        id: "commandcode-main".into(),
        provider: "commandcode".into(),
        model: Some("claude-sonnet-4".into()),
        quota: Some(commandcode.clone()),
        cooldown: Some(json!({"active": false})),
        ..Default::default()
    };
    let detail = super::super::quota_view::account_detail_lines(&account, now, false).join("\n");
    assert!(detail.contains("14.00/14.00 currency"), "{detail}");
    assert!(detail.contains("27.74/35.00 currency"), "{detail}");
    assert!(
        !detail.contains("27.7413") && !detail.contains("28/35"),
        "currency window must format cleanly to 2 decimals:\n{detail}"
    );

    let mut snap = routing("commandcode-main");
    snap.quota = Some(super::quota_summary_at(&commandcode, now));
    snap.quota_raw = Some(commandcode);
    let panel_rows = super::super::quota_view::status_panel_quota_rows(&snap, now, false);
    assert!(
        panel_rows
            .iter()
            .any(|(k, v)| k == "windows" && v.contains("5h $14.00") && v.contains("7d $27.74")),
        "{panel_rows:?}"
    );
}
