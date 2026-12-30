use super::super::routing::RoutingAccount;
use super::*;
use crate::file_backed::app::FileBackedEvent;
use crossterm::event::{Event, KeyEventKind};
use serde_json::json;
use std::collections::BTreeMap;

fn overview() -> RoutingOverview {
    RoutingOverview {
        accounts: vec![RoutingAccount {
            id: "router".into(),
            provider: "openrouter".into(),
            model: Some("vendor/model".into()),
            models: vec!["vendor/model".into()],
            calibrated: false,
            has_billing_key: false,
            quota: Some(
                json!({"balance": {"kind": "reported", "amount": 12.34, "currency": "USD"}}),
            ),
            cooldown: Some(json!({"active": true, "remaining_secs": 30})),
        }],
        roles: BTreeMap::from([(RoutingRole::System1, "pools/coding".into())]),
        pools: vec![
            RoutingPool {
                id: "coding".into(),
                strategy: "quota_aware".into(),
                candidates: vec![candidate()],
                pin: Some("router".into()),
                sticky: Some("router".into()),
                cross_model_fallback: true,
            },
            RoutingPool {
                id: "unused".into(),
                strategy: "ordered".into(),
                candidates: vec![candidate()],
                ..Default::default()
            },
        ],
    }
}

fn candidate() -> RoutingCandidate {
    RoutingCandidate {
        account: "router".into(),
        model: "vendor/model".into(),
    }
}

fn key(app: &mut FileBackedApp, code: KeyCode) {
    assert!(
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
            .is_none()
    );
}

fn paste(app: &mut FileBackedApp, text: &str) {
    app.dispatch(FileBackedEvent::Terminal(Event::Paste(text.into())));
}

fn opened(command: &str) -> FileBackedApp {
    let mut app = FileBackedApp::new("/agent/1".into());
    app.routing_flow.available = true;
    assert!(app.handle_command(command).is_none());
    finish(&mut app, RoutingControl::Overview, overview());
    app
}

fn finish(app: &mut FileBackedApp, expected: RoutingControl, overview: RoutingOverview) {
    let flow = &mut app.routing_flow;
    assert_eq!(flow.request.take(), Some(expected));
    assert!(flow.apply(
        flow.generation,
        Ok(RoutingResult {
            overview,
            notice: None
        })
    ));
}

fn labels(app: &FileBackedApp) -> Vec<String> {
    let flow = &app.routing_flow;
    flow.entries(&flow.pages.last().unwrap().0)
        .into_iter()
        .map(|entry| entry.label)
        .collect()
}

#[test]
fn aliases_open_local_routing_and_are_completable() {
    for (command, first) in [
        ("/routing", "router"),
        ("/roles", "default"),
        ("/accounts", "router"),
        ("/quota", "router"),
    ] {
        let mut app = opened(command);
        assert!(labels(&app)[0].starts_with(first));
        assert!(
            app.completion_sources
                .commands
                .iter()
                .any(|entry| entry.value == command[1..])
        );
        key(&mut app, KeyCode::Esc);
        assert!(!app.routing_flow.is_active());
    }
    let mut app = FileBackedApp::new("/agent/1".into());
    app.handle_command("/routing");
    assert!(!app.routing_flow.is_active());
    assert!(app.notice.unwrap().contains("unavailable in this Host"));
}

#[test]
fn account_details_and_refresh_actions() {
    let mut app = opened("/quota");
    assert!(labels(&app)[0].contains("quota $12.34"));
    app.handle_key(KeyEvent::new_with_kind(
        KeyCode::Enter,
        KeyModifiers::NONE,
        KeyEventKind::Release,
    ));
    assert_eq!(app.routing_flow.pages.len(), 1);
    key(&mut app, KeyCode::Enter);
    let flow = &app.routing_flow;
    let details = page_details(&flow.pages.last().unwrap().0, flow.overview.as_ref()).join("\n");
    for value in ["openrouter", "vendor/model", "quota $12.34", "cool 30s"] {
        assert!(details.contains(value), "{details}");
    }
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.routing_flow.pages.len(), 2);
    finish(
        &mut app,
        RoutingControl::RefreshQuotas {
            account: Some("router".into()),
        },
        overview(),
    );
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Enter);
    finish(
        &mut app,
        RoutingControl::RefreshQuotas { account: None },
        overview(),
    );
}

#[test]
fn role_can_bind_to_pool_or_model_and_can_be_withheld() {
    let mut app = opened("/roles");
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    assert_eq!(
        labels(&app),
        [
            "Bind role",
            "Create calibrated_first fallback pool",
            "Withhold role"
        ]
    );

    // Visual picker binds pool first, then account/model, and still allows manual entry.
    key(&mut app, KeyCode::Enter);
    let picker_labels = labels(&app);
    assert!(
        picker_labels[0].starts_with("pools/coding"),
        "{picker_labels:?}"
    );
    assert!(
        picker_labels[2].contains("router / vendor/model"),
        "{picker_labels:?}"
    );
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    finish(
        &mut app,
        RoutingControl::SetRole {
            role: RoutingRole::System1,
            target: Some("accounts/router/call/vendor%2Fmodel".into()),
        },
        overview(),
    );

    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    finish(
        &mut app,
        RoutingControl::SetRole {
            role: RoutingRole::System1,
            target: Some("pools/coding".into()),
        },
        overview(),
    );

    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    assert!(app.routing_flow.request.is_none());
    paste(&mut app, "pools/unused");
    key(&mut app, KeyCode::Enter);
    finish(
        &mut app,
        RoutingControl::SetRole {
            role: RoutingRole::System1,
            target: Some("pools/unused".into()),
        },
        overview(),
    );

    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    assert!(
        app.routing_flow.request.is_none(),
        "confirmation defaults to Cancel"
    );
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    let mut after = overview();
    after.roles.clear();
    finish(
        &mut app,
        RoutingControl::SetRole {
            role: RoutingRole::System1,
            target: None,
        },
        after,
    );
    assert_eq!(
        labels(&app),
        ["Bind role", "Create calibrated_first fallback pool"]
    );
}

#[test]
fn pools_show_affinity_and_allow_pin_unpin_clear_create_and_remove() {
    let mut app = opened("/routing");
    key(&mut app, KeyCode::BackTab);
    key(&mut app, KeyCode::Enter);
    let flow = &app.routing_flow;
    let details = page_details(&flow.pages.last().unwrap().0, flow.overview.as_ref()).join("\n");
    for value in [
        "quota_aware",
        "Pin  router",
        "Sticky  router",
        "Cross-model fallback  on",
    ] {
        assert!(details.contains(value), "{details}");
    }
    assert_eq!(
        labels(&app),
        [
            "Edit pool",
            "Bind to default role",
            "Bind to system2 role",
            "Unpin",
            "Clear affinity",
            "Pin router / vendor/model"
        ]
    );
    let pool = "coding".to_string();
    // Quick-bind pool to default role.
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    let mut with_default = overview();
    with_default
        .roles
        .insert(RoutingRole::Default, "pools/coding".into());
    finish(
        &mut app,
        RoutingControl::SetRole {
            role: RoutingRole::Default,
            target: Some("pools/coding".into()),
        },
        with_default.clone(),
    );

    // Unpin, Clear affinity, Pin (rows shifted by 1 now that Bind to default role is omitted).
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    finish(
        &mut app,
        RoutingControl::SetPoolPin {
            pool: pool.clone(),
            account: None,
        },
        with_default.clone(),
    );
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    finish(
        &mut app,
        RoutingControl::ClearPoolAffinity { pool: pool.clone() },
        with_default.clone(),
    );
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    finish(
        &mut app,
        RoutingControl::SetPoolPin {
            pool,
            account: Some("router".into()),
        },
        with_default,
    );
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    let mut updated = overview();
    updated.pools.pop();
    finish(
        &mut app,
        RoutingControl::RemovePool {
            pool: "unused".into(),
        },
        updated.clone(),
    );

    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Enter);
    // Enter Name editor, paste "review", confirm.
    key(&mut app, KeyCode::Enter);
    paste(&mut app, "review");
    key(&mut app, KeyCode::Enter);
    // Saving with no candidates fails validation.
    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Enter);
    assert!(
        app.routing_flow.request.is_none(),
        "empty pool must be rejected"
    );
    // Add candidate via visual picker.
    key(&mut app, KeyCode::Up);
    key(&mut app, KeyCode::Up);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    // Save pool.
    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Enter);
    updated.pools.push(RoutingPool {
        id: "review".into(),
        ..Default::default()
    });
    finish(
        &mut app,
        RoutingControl::CreatePool {
            id: "review".into(),
            strategy: "ordered".into(),
            candidates: vec![candidate()],
            cross_model_fallback: false,
            bind_role: None,
        },
        updated,
    );
    assert!(labels(&app)[1].starts_with("review"));
}

#[test]
fn pool_creation_converts_callable_paths_to_raw_model_ids() {
    for (path, model) in [
        ("accounts/router/call/vendor%2Fmodel", "vendor/model"),
        ("accounts/router/call/vendor%2fmodel", "vendor/model"),
        ("accounts/router/call/vendor/model", "vendor/model"),
        ("accounts/router/call/a%252Fb", "a%2Fb"),
        ("accounts/router/call/vendor/a%2Fb", "vendor/a%2Fb"),
    ] {
        let mut app = opened("/routing");
        key(&mut app, KeyCode::BackTab);
        key(&mut app, KeyCode::End);
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Enter);
        paste(&mut app, "review");
        key(&mut app, KeyCode::Enter);
        // Move to "Add candidate manually..." (row above Save pool).
        key(&mut app, KeyCode::End);
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Enter);
        paste(&mut app, path);
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::End);
        key(&mut app, KeyCode::Enter);
        assert_eq!(
            app.routing_flow.request,
            Some(RoutingControl::CreatePool {
                id: "review".into(),
                strategy: "ordered".into(),
                candidates: vec![RoutingCandidate {
                    account: "router".into(),
                    model: model.into(),
                }],
                cross_model_fallback: false,
                bind_role: None,
            }),
            "{path}"
        );
    }
}

#[test]
fn pool_builder_supports_strategy_cross_model_candidate_reorder_edit_and_role_bind() {
    let mut custom = overview();
    custom.accounts.push(RoutingAccount {
        id: "backup".into(),
        provider: "commandcode".into(),
        model: Some("claude-sonnet-5".into()),
        models: vec!["claude-sonnet-5".into()],
        calibrated: false,
        has_billing_key: false,
        quota: None,
        cooldown: None,
    });

    let mut app = FileBackedApp::new("/agent/1".into());
    app.routing_flow.available = true;
    assert!(app.handle_command("/routing").is_none());
    finish(&mut app, RoutingControl::Overview, custom.clone());
    key(&mut app, KeyCode::BackTab); // Pools
    key(&mut app, KeyCode::End); // Create pool
    key(&mut app, KeyCode::Enter);

    // Name: multi
    key(&mut app, KeyCode::Enter);
    paste(&mut app, "multi");
    key(&mut app, KeyCode::Enter);
    // Strategy -> quota_aware
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Right);
    // Cross-model -> on
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    // Bind role -> default
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Right);
    // Pick candidate 1 (router / vendor/model)
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    // Add candidate 2 (backup / claude-sonnet-5)
    key(&mut app, KeyCode::Down); // Candidate 1 -> Add candidate (pick)
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Down); // router -> backup
    key(&mut app, KeyCode::Enter);
    // Move Candidate 2 (cursor is already at row 5) up ahead of Candidate 1.
    key(&mut app, KeyCode::Left);
    // Save pool
    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Enter);

    let mut after_create = custom.clone();
    after_create.pools.push(RoutingPool {
        id: "multi".into(),
        strategy: "quota_aware".into(),
        candidates: vec![
            RoutingCandidate {
                account: "backup".into(),
                model: "claude-sonnet-5".into(),
            },
            candidate(),
        ],
        pin: None,
        sticky: None,
        cross_model_fallback: true,
    });
    finish(
        &mut app,
        RoutingControl::CreatePool {
            id: "multi".into(),
            strategy: "quota_aware".into(),
            candidates: vec![
                RoutingCandidate {
                    account: "backup".into(),
                    model: "claude-sonnet-5".into(),
                },
                candidate(),
            ],
            cross_model_fallback: true,
            bind_role: Some(RoutingRole::Default),
        },
        after_create.clone(),
    );

    // Open the created pool ("multi" at index 2) and Edit pool -> calibrated_first, cross-model off.
    assert!(labels(&app)[2].starts_with("multi"), "{:?}", labels(&app));
    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Up);
    key(&mut app, KeyCode::Enter); // Open Page::Pool("multi")
    key(&mut app, KeyCode::Enter); // Open Edit pool (first row)
    key(&mut app, KeyCode::Right); // quota_aware -> calibrated_first
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Left); // Cross-model on -> off
    // Remove Candidate 1 using 'x'
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Char('x'));
    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Enter);
    assert_eq!(
        app.routing_flow.request,
        Some(RoutingControl::UpdatePool {
            id: "multi".into(),
            strategy: "calibrated_first".into(),
            candidates: vec![candidate()],
            cross_model_fallback: false,
        })
    );
}

#[test]
fn system1_page_offers_one_click_calibrated_first_fallback_pool_scheme_a() {
    let custom = RoutingOverview {
        accounts: vec![
            RoutingAccount {
                id: "router".into(),
                provider: "openrouter".into(),
                model: Some("vendor/model".into()),
                models: vec!["vendor/model".into()],
                calibrated: false,
                has_billing_key: false,
                quota: None,
                cooldown: None,
            },
            RoutingAccount {
                id: "typesafe-main".into(),
                provider: "typesafe".into(),
                model: Some("jev-1.13.0".into()),
                models: vec!["jev-1.13.0".into()],
                calibrated: true,
                has_billing_key: false,
                quota: None,
                cooldown: None,
            },
        ],
        pools: Vec::new(),
        roles: BTreeMap::new(),
    };
    let mut app = FileBackedApp::new("/agent/1".into());
    app.routing_flow.available = true;
    assert!(app.handle_command("/roles").is_none());
    finish(&mut app, RoutingControl::Overview, custom);

    // System2 remains withheld without fallback-pool shortcut.
    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Enter);
    assert_eq!(labels(&app), ["Bind role"]);
    key(&mut app, KeyCode::Esc);

    // System1 exposes one-click Scheme A fallback pool creation.
    key(&mut app, KeyCode::Home);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    assert_eq!(
        labels(&app),
        ["Bind role", "Create calibrated_first fallback pool"]
    );
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    let draft_labels = labels(&app);
    assert!(
        draft_labels[0].contains("system1-fallback"),
        "{draft_labels:?}"
    );
    assert!(
        draft_labels[1].contains("calibrated_first"),
        "{draft_labels:?}"
    );
    assert!(draft_labels[2].contains("on"), "{draft_labels:?}");
    assert!(draft_labels[3].contains("system1"), "{draft_labels:?}");

    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Enter);
    assert_eq!(
        app.routing_flow.request,
        Some(RoutingControl::CreatePool {
            id: "system1-fallback".into(),
            strategy: "calibrated_first".into(),
            candidates: vec![
                RoutingCandidate {
                    account: "typesafe-main".into(),
                    model: "jev-1.13.0".into(),
                },
                RoutingCandidate {
                    account: "router".into(),
                    model: "vendor/model".into(),
                },
            ],
            cross_model_fallback: true,
            bind_role: Some(RoutingRole::System1),
        })
    );
}

#[tokio::test]
async fn routing_dispatch_ignores_stale_results_and_can_retry_host_errors() {
    let mut app = FileBackedApp::new("/agent/1".into());
    app.routing_flow.available = true;
    app.handle_command("/routing");
    let initial = app.routing_flow.generation;
    key(&mut app, KeyCode::Esc);
    app.handle_command("/roles");
    assert!(
        !app.routing_flow
            .apply(initial, Ok(RoutingResult::default()))
    );
    let handler: RoutingControlHandler = Arc::new(|control| {
        Box::pin(async move {
            assert_eq!(control, RoutingControl::Overview);
            anyhow::bail!("Connection Service is starting")
        })
    });
    let mut tasks = RoutingTasks::new();
    dispatch(&mut app.routing_flow, &handler, &mut tasks);
    let (generation, is_bg, result) = tasks.join_next().await.unwrap().unwrap();
    assert!(!is_bg);
    assert!(!app.routing_flow.apply(generation, result));
    assert_eq!(labels(&app), ["Retry"]);
    assert_eq!(
        app.routing_flow.feedback,
        Some(("Connection Service is starting".into(), true))
    );
    key(&mut app, KeyCode::Enter);
    finish(&mut app, RoutingControl::Overview, overview());
    assert!(labels(&app)[0].starts_with("default"));
}

#[test]
fn role_view_decodes_callable_model_slashes_and_explains_withheld_roles() {
    let mut app = FileBackedApp::new("/agent/1".into());
    app.routing_flow.available = true;
    assert!(app.handle_command("/roles").is_none());
    let mut custom = overview();
    custom.roles.insert(
        RoutingRole::Default,
        "accounts/commandcode-main/call/deepseek%2Fdeepseek-v4-flash".into(),
    );
    finish(&mut app, RoutingControl::Overview, custom);
    assert_eq!(
        labels(&app)[0],
        "default  ·  accounts/commandcode-main/call/deepseek/deepseek-v4-flash"
    );

    key(&mut app, KeyCode::Enter);
    let flow = &app.routing_flow;
    let default_details =
        page_details(&flow.pages.last().unwrap().0, flow.overview.as_ref()).join("\n");
    assert!(default_details.contains("accounts/commandcode-main/call/deepseek/deepseek-v4-flash"));

    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Enter);
    let flow = &app.routing_flow;
    let system2_details =
        page_details(&flow.pages.last().unwrap().0, flow.overview.as_ref()).join("\n");
    assert!(system2_details.contains("withheld (unbound"));
}

#[test]
fn slash_quota_triggers_non_blocking_swr_refresh_for_stale_active_accounts_and_skips_fresh() {
    let now = quota_view::unix_now();

    // 1. Stale active-probe account (`openrouter`, captured 300s ago) triggers non-blocking SWR.
    let stale_overview = RoutingOverview {
        accounts: vec![RoutingAccount {
            id: "router".into(),
            provider: "openrouter".into(),
            model: Some("vendor/model".into()),
            models: vec!["vendor/model".into()],
            calibrated: false,
            has_billing_key: false,
            quota: Some(json!({
                "captured_at_unix": now - 300,
                "availability": "reported",
                "source": "active_api",
                "balance": {"kind": "reported", "amount": 10.0, "currency": "USD"}
            })),
            cooldown: None,
        }],
        ..Default::default()
    };
    let mut app = FileBackedApp::new("/agent/1".into());
    app.routing_flow.available = true;
    assert!(app.handle_command("/quota").is_none());
    finish(&mut app, RoutingControl::Overview, stale_overview);

    // Cached overview is visible immediately AND SWR background refresh is queued.
    assert!(labels(&app)[0].contains("quota $10.00"));
    assert!(app.routing_flow.bg_refreshing);
    assert_eq!(
        app.routing_flow.bg_request.take(),
        Some(RoutingControl::RefreshStaleQuotas {
            account: None,
            stale_secs: SWR_STALE_SECS,
        })
    );

    // Navigation remains completely responsive while SWR refresh is in flight.
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.routing_flow.pages.len(), 2);

    // Background completion updates overview in place without popping the user's Account page.
    let updated_overview = RoutingOverview {
        accounts: vec![RoutingAccount {
            id: "router".into(),
            provider: "openrouter".into(),
            model: Some("vendor/model".into()),
            models: vec!["vendor/model".into()],
            calibrated: false,
            has_billing_key: false,
            quota: Some(json!({
                "captured_at_unix": now,
                "availability": "reported",
                "source": "active_api",
                "balance": {"kind": "reported", "amount": 42.5, "currency": "USD"}
            })),
            cooldown: None,
        }],
        ..Default::default()
    };
    assert!(app.routing_flow.apply_bg(
        app.routing_flow.bg_generation,
        Ok(RoutingResult {
            overview: updated_overview,
            notice: None,
        })
    ));
    assert!(!app.routing_flow.bg_refreshing);
    assert_eq!(app.routing_flow.pages.len(), 2);
    let details = page_details(
        &app.routing_flow.pages.last().unwrap().0,
        app.routing_flow.overview.as_ref(),
    )
    .join("\n");
    assert!(details.contains("$42.50"), "{details}");

    // Pressing 'r' on Account detail forces an immediate single-account probe.
    key(&mut app, KeyCode::Char('r'));
    assert_eq!(
        app.routing_flow.request.take(),
        Some(RoutingControl::RefreshQuotas {
            account: Some("router".into())
        })
    );

    // 2. Fresh active account (captured 10s ago) does NOT trigger SWR refresh.
    let fresh_overview = RoutingOverview {
        accounts: vec![RoutingAccount {
            id: "router".into(),
            provider: "openrouter".into(),
            model: Some("vendor/model".into()),
            models: vec!["vendor/model".into()],
            calibrated: false,
            has_billing_key: false,
            quota: Some(json!({
                "captured_at_unix": now - 10,
                "availability": "reported",
                "source": "active_api",
                "balance": {"kind": "reported", "amount": 42.5, "currency": "USD"}
            })),
            cooldown: None,
        }],
        ..Default::default()
    };
    let mut fresh_app = FileBackedApp::new("/agent/1".into());
    fresh_app.routing_flow.available = true;
    fresh_app.handle_command("/quota");
    finish(&mut fresh_app, RoutingControl::Overview, fresh_overview);
    assert!(fresh_app.routing_flow.bg_request.is_none());
    assert!(!fresh_app.routing_flow.bg_refreshing);

    // 3. Well-known custom endpoints (Moonshot/SiliconFlow) without preset trigger SWR too.
    let custom_overview = RoutingOverview {
        accounts: vec![RoutingAccount {
            id: "moonshot-main".into(),
            provider: "openai_chat_completions_compatible".into(),
            model: Some("moonshot-v1-8k".into()),
            models: vec!["moonshot-v1-8k".into()],
            calibrated: false,
            has_billing_key: false,
            quota: Some(json!({
                "captured_at_unix": null,
                "availability": "unknown",
                "meta": {"console_url": "https://platform.moonshot.ai/console/account"}
            })),
            cooldown: None,
        }],
        ..Default::default()
    };
    let mut custom_app = FileBackedApp::new("/agent/1".into());
    custom_app.routing_flow.available = true;
    custom_app.handle_command("/quota");
    finish(&mut custom_app, RoutingControl::Overview, custom_overview);
    assert_eq!(
        custom_app.routing_flow.bg_request.take(),
        Some(RoutingControl::RefreshStaleQuotas {
            account: None,
            stale_secs: SWR_STALE_SECS,
        })
    );

    // 4. Passive headers advancing `captured_at_unix` must not suppress SWR when `active_captured_at_unix` is stale.
    let passive_masked_overview = RoutingOverview {
        accounts: vec![RoutingAccount {
            id: "router".into(),
            provider: "openrouter".into(),
            model: Some("vendor/model".into()),
            models: vec!["vendor/model".into()],
            calibrated: false,
            has_billing_key: false,
            quota: Some(json!({
                "captured_at_unix": now - 5,
                "active_captured_at_unix": now - 300,
                "availability": "reported",
                "source": "active_api",
                "balance": {"kind": "reported", "amount": 42.5, "currency": "USD"}
            })),
            cooldown: None,
        }],
        ..Default::default()
    };
    let mut masked_app = FileBackedApp::new("/agent/1".into());
    masked_app.routing_flow.available = true;
    masked_app.handle_command("/quota");
    finish(
        &mut masked_app,
        RoutingControl::Overview,
        passive_masked_overview,
    );
    assert_eq!(
        masked_app.routing_flow.bg_request.take(),
        Some(RoutingControl::RefreshStaleQuotas {
            account: None,
            stale_secs: SWR_STALE_SECS,
        })
    );
}

#[test]
fn quota_account_detail_renders_balances_windows_pace_spend_local_usage_and_console() {
    let now = quota_view::unix_now();
    let resets_5h = now + 2 * 3_600 + 14 * 60;
    let account = RoutingAccount {
        id: "openrouter-main".into(),
        provider: "openrouter".into(),
        model: Some("anthropic/claude-sonnet-4".into()),
        models: vec!["anthropic/claude-sonnet-4".into()],
        calibrated: false,
        has_billing_key: true,
        quota: Some(json!({
            "preset": "openrouter",
            "captured_at_unix": now - 120,
            "availability": "reported",
            "source": "active_api",
            "balance": {"kind": "reported", "amount": 42.5, "currency": "USD"},
            "balances": [
                {"scope": "account", "currency": "USD", "remaining": 42.5, "limit": 100.0, "used": 57.5},
                {"scope": "api_key", "currency": "USD", "remaining": 15.0, "limit": 20.0, "used": 5.0, "reset_period": "monthly"}
            ],
            "windows": [{
                "id": "5h",
                "label": "5-hour rolling",
                "unit": "percent",
                "limit": 100.0,
                "used": 35.0,
                "remaining": 65.0,
                "window_secs": 18000,
                "resets_at_unix": resets_5h,
                "source": "active_api"
            }],
            "reported_spend": {"currency": "USD", "daily": 1.25, "weekly": 8.40, "monthly": 24.10},
            "meta": {
                "plan": "pro",
                "is_available": true,
                "console_url": "https://openrouter.ai/settings/credits",
                "detail_code": "key_scope_only"
            },
            "local_usage": {
                "updated_at_unix": now,
                "today": {"requests": 12, "input_tokens": 48000, "output_tokens": 9200, "cached_tokens": 0, "known_cost_usd": 0.14},
                "last_7d": {"requests": 94, "input_tokens": 390000, "output_tokens": 71000, "cached_tokens": 0},
                "last_30d": {"requests": 310, "input_tokens": 1250000, "output_tokens": 230000, "cached_tokens": 0, "known_cost_usd": 3.85}
            }
        })),
        cooldown: Some(json!({"active": false})),
    };

    let detail = quota_view::account_detail_lines(&account, now, false).join("\n");
    for expected in [
        "openrouter · plan pro",
        "source live · updated 2m ago",
        "Balance (account)  $42.50 USD",
        "Balance (api_key)  $15.00 USD",
        "resets monthly",
        "5h (5-hour rolling)",
        "65% left",
        "pace ",
        "resets in 2h 14m",
        "Spend     today $1.25 · 7d $8.40 · 30d $24.10",
        "Local     today 12 req / 57.2k tok ($0.14)",
        "(Alan local)",
        "API key scope only",
        "https://openrouter.ai/settings/credits",
        "read-only admin key configured",
    ] {
        assert!(
            detail.contains(expected),
            "missing `{expected}` in:\n{detail}"
        );
    }
    assert!(
        !detail.contains(&resets_5h.to_string()),
        "raw Unix timestamp leaked into detail:\n{detail}"
    );
    assert!(
        !detail.contains("7d 94 req / 461k tok ($0.00)"),
        "must not fabricate $0.00 when known_cost_usd is None:\n{detail}"
    );

    let dumb_detail = quota_view::account_detail_lines(&account, now, true).join("\n");
    assert!(
        dumb_detail.is_ascii(),
        "dumb detail must be pure ASCII:\n{dumb_detail}"
    );
    assert!(dumb_detail.contains("[#######---]"), "{dumb_detail}");
}
