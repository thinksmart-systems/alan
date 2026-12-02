use std::sync::{Arc, Mutex};

use axum::{
    Router,
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde_json::json;
use tokio::net::TcpListener;

use super::{HttpQuotaProbe, QuotaAvailability, QuotaProbe};
use crate::routing::ProviderPreset;

#[derive(Clone, Default)]
struct Captured {
    authorization: Arc<Mutex<Vec<Option<String>>>>,
}

async fn spawn(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), handle)
}

fn capture_authorization(headers: &HeaderMap, captured: &Captured) {
    captured.authorization.lock().unwrap().push(
        headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(ToString::to_string),
    );
}

#[tokio::test]
async fn opencode_go_usage_probe_reports_windows_and_sends_bearer() {
    let captured = Captured::default();
    let app = Router::new()
        .route(
            "/zen/go/v1/usage",
            get(
                |State(state): State<Captured>, headers: HeaderMap| async move {
                    capture_authorization(&headers, &state);
                    axum::Json(json!({
                        "windows": [{
                            "id": "weekly",
                            "unit": "tokens",
                            "limit": 1_000_000,
                            "used": 250_000,
                            "remaining": 750_000,
                            "resets_at_unix": 1_800_000_000
                        }]
                    }))
                },
            ),
        )
        .with_state(captured.clone());
    let (base, handle) = spawn(app).await;

    let probe = HttpQuotaProbe::with_usage_url(
        ProviderPreset::OpenCodeGo,
        format!("{base}/zen/go/v1/usage"),
    );
    let snapshot = probe.probe(Some("go-secret")).await;

    assert_eq!(snapshot.availability, QuotaAvailability::Reported);
    assert_eq!(snapshot.windows.len(), 1);
    assert_eq!(snapshot.windows[0].id, "weekly");
    assert_eq!(snapshot.windows[0].remaining, Some(750_000.0));
    assert_eq!(
        captured.authorization.lock().unwrap().as_slice(),
        [Some("Bearer go-secret".to_string())]
    );
    handle.abort();
}

#[tokio::test]
async fn openrouter_credits_probe_reports_remaining_balance() {
    let app = Router::new().route(
        "/api/v1/credits",
        get(|| async {
            axum::Json(json!({
                "data": {"total_credits": 100.0, "total_usage": 25.25}
            }))
        }),
    );
    let (base, handle) = spawn(app).await;

    let probe = HttpQuotaProbe::with_usage_url(
        ProviderPreset::OpenRouter,
        format!("{base}/api/v1/credits"),
    );
    let snapshot = probe.probe(Some("or-secret")).await;

    assert_eq!(snapshot.availability, QuotaAvailability::Reported);
    assert_eq!(snapshot.balance.amount(), Some(74.75));
    assert_eq!(snapshot.balance.currency(), Some("USD"));
    handle.abort();
}

#[tokio::test]
async fn deepseek_balance_probe_reports_currency_amount() {
    let app = Router::new().route(
        "/user/balance",
        get(|| async {
            axum::Json(json!({
                "is_available": true,
                "balance_infos": [{
                    "currency": "CNY",
                    "total_balance": "110.00"
                }]
            }))
        }),
    );
    let (base, handle) = spawn(app).await;

    let probe =
        HttpQuotaProbe::with_usage_url(ProviderPreset::DeepSeek, format!("{base}/user/balance"));
    let snapshot = probe.probe(None).await;

    assert_eq!(snapshot.availability, QuotaAvailability::Reported);
    assert_eq!(snapshot.balance.amount(), Some(110.0));
    assert_eq!(snapshot.balance.currency(), Some("CNY"));
    handle.abort();
}

#[tokio::test]
async fn commandcode_best_effort_degrades_silently_on_404() {
    let (base, handle) = spawn(Router::new()).await;
    let probe = HttpQuotaProbe::with_usage_url(
        ProviderPreset::CommandCode,
        format!("{base}/provider/v1/usage"),
    );

    let snapshot = probe.probe(Some("cc-secret")).await;
    assert_eq!(snapshot.availability, QuotaAvailability::Unknown);
    assert_eq!(snapshot.balance.amount(), None);
    assert!(snapshot.windows.is_empty());
    handle.abort();
}

#[tokio::test]
async fn commandcode_best_effort_parses_credit_balance_when_available() {
    let captured = Captured::default();
    let app = Router::new()
        .route(
            "/provider/v1/usage",
            get(
                |State(state): State<Captured>, headers: HeaderMap| async move {
                    capture_authorization(&headers, &state);
                    axum::Json(json!({
                        "usage": {
                            "credits": 12.5,
                            "currency": "USD",
                            "windows": [{"id": "monthly", "unit": "credits", "remaining": 12.5}]
                        }
                    }))
                },
            ),
        )
        .route(
            "/alpha/whoami",
            get(
                |State(state): State<Captured>, headers: HeaderMap| async move {
                    capture_authorization(&headers, &state);
                    StatusCode::INTERNAL_SERVER_ERROR
                },
            ),
        )
        .with_state(captured.clone());
    let (base, handle) = spawn(app).await;
    let probe = HttpQuotaProbe::with_usage_url(
        ProviderPreset::CommandCode,
        format!("{base}/provider/v1/usage"),
    );

    let snapshot = probe.probe(Some("cc-secret")).await;
    assert_eq!(snapshot.availability, QuotaAvailability::Reported);
    assert_eq!(snapshot.balance.amount(), Some(12.5));
    assert_eq!(snapshot.windows.len(), 1);
    assert_eq!(
        captured.authorization.lock().unwrap().as_slice(),
        [Some("Bearer cc-secret".to_string())],
    );
    handle.abort();
}

#[tokio::test]
async fn commandcode_credits_probe_discovers_and_encodes_org_scope() {
    let captured = Captured::default();
    let app = Router::new()
        .route(
            "/alpha/whoami",
            get(|State(state): State<Captured>, headers: HeaderMap| async move {
                capture_authorization(&headers, &state);
                axum::Json(json!({"org":{"id":"org/1 +&"}}))
            }),
        )
        .route(
            "/proxy/alpha/billing/credits",
            get(|State(state): State<Captured>, headers: HeaderMap, RawQuery(query): RawQuery| async move {
                capture_authorization(&headers, &state);
                assert_eq!(query.as_deref(), Some("orgId=org%2F1+%2B%26"));
                axum::Json(json!({
                    "credits":{"monthlyCredits":20,"purchasedCredits":5,"freeCredits":2.5},
                    "windowLimits":{"weekly":{"used":7,"cap":20,"resetAt":1800000000000_i64}}
                }))
            }),
        )
        .with_state(captured.clone());
    let (base, handle) = spawn(app).await;
    let probe = HttpQuotaProbe::with_usage_url(
        ProviderPreset::CommandCode,
        format!("{base}/proxy/alpha/billing/credits"),
    );
    let snapshot = probe.probe(Some("cc-secret")).await;
    assert_eq!(snapshot.availability, QuotaAvailability::Reported);
    assert_eq!(snapshot.balance.amount(), Some(27.5));
    assert_eq!(snapshot.windows[0].id, "7d");
    assert_eq!(snapshot.windows[0].resets_at_unix, Some(1_800_000_000));
    assert_eq!(
        captured.authorization.lock().unwrap().as_slice(),
        [
            Some("Bearer cc-secret".to_string()),
            Some("Bearer cc-secret".to_string())
        ],
    );
    handle.abort();
}

#[tokio::test]
async fn commandcode_credits_probe_continues_without_org_after_identity_failure() {
    let app = Router::new()
        .route("/alpha/whoami", get(|| async { StatusCode::UNAUTHORIZED }))
        .route(
            "/alpha/billing/credits",
            get(|RawQuery(query): RawQuery| async move {
                assert_eq!(query, None);
                axum::Json(json!({"credits":{"freeCredits":3}}))
            }),
        );
    let (base, handle) = spawn(app).await;
    let probe = HttpQuotaProbe::with_usage_url(
        ProviderPreset::CommandCode,
        format!("{base}/alpha/billing/credits"),
    );
    assert_eq!(
        probe.probe(Some("cc-secret")).await.balance.amount(),
        Some(3.0)
    );
    handle.abort();
}

#[tokio::test]
async fn active_probe_failure_degrades_to_unavailable() {
    let app = Router::new().route(
        "/zen/go/v1/usage",
        get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
    );
    let (base, handle) = spawn(app).await;
    let probe = HttpQuotaProbe::with_usage_url(
        ProviderPreset::OpenCodeGo,
        format!("{base}/zen/go/v1/usage"),
    );

    let snapshot = probe.probe(Some("go-secret")).await;
    assert_eq!(snapshot.availability, QuotaAvailability::Unavailable);
    assert_eq!(snapshot.balance.amount(), None);
    assert!(snapshot.windows.is_empty());
    handle.abort();
}

#[tokio::test]
async fn unrecognized_active_document_stays_unknown_not_zero() {
    let app = Router::new().route(
        "/zen/go/v1/usage",
        get(|| async { axum::Json(json!({"detail": "no usage data"})) }),
    );
    let (base, handle) = spawn(app).await;
    let probe = HttpQuotaProbe::with_usage_url(
        ProviderPreset::OpenCodeGo,
        format!("{base}/zen/go/v1/usage"),
    );

    let snapshot = probe.probe(None).await;
    assert_eq!(snapshot.availability, QuotaAvailability::Unknown);
    assert_eq!(snapshot.balance.amount(), None);
    handle.abort();
}
