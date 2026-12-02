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
    for target in ["accounts/router/call/vendor/model", "pools/coding"] {
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Enter);
        assert!(app.routing_flow.request.is_none());
        paste(&mut app, target);
        key(&mut app, KeyCode::Enter);
        finish(
            &mut app,
            RoutingControl::SetRole {
                role: RoutingRole::System1,
                target: Some(target.into()),
            },
            overview(),
        );
    }
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    assert!(
        app.routing_flow.request.is_none(),
        "confirmation defaults to Cancel"
    );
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
    assert_eq!(labels(&app), ["Bind role"]);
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
        ["Unpin", "Clear affinity", "Pin router / vendor/model"]
    );
    let pool = "coding".to_string();
    key(&mut app, KeyCode::Enter);
    finish(
        &mut app,
        RoutingControl::SetPoolPin {
            pool: pool.clone(),
            account: None,
        },
        overview(),
    );
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    finish(
        &mut app,
        RoutingControl::ClearPoolAffinity { pool: pool.clone() },
        overview(),
    );
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    finish(
        &mut app,
        RoutingControl::SetPoolPin {
            pool,
            account: Some("router".into()),
        },
        overview(),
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
    paste(&mut app, "review");
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Enter);
    assert!(
        app.routing_flow.request.is_none(),
        "empty pool must be rejected"
    );
    paste(&mut app, "accounts/router/call/vendor/model");
    key(&mut app, KeyCode::Enter);
    updated.pools.push(RoutingPool {
        id: "review".into(),
        ..Default::default()
    });
    finish(
        &mut app,
        RoutingControl::CreatePool {
            id: "review".into(),
            candidates: vec![candidate()],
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
        paste(&mut app, "review");
        key(&mut app, KeyCode::Tab);
        paste(&mut app, path);
        key(&mut app, KeyCode::Enter);
        assert_eq!(
            app.routing_flow.request,
            Some(RoutingControl::CreatePool {
                id: "review".into(),
                candidates: vec![RoutingCandidate {
                    account: "router".into(),
                    model: model.into(),
                }],
            }),
            "{path}"
        );
    }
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
    let (generation, result) = tasks.join_next().await.unwrap().unwrap();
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
