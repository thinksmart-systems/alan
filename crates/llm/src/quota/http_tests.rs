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

#[tokio::test]
async fn openrouter_probe_combines_key_and_credits_and_handles_credits_403() {
    use super::{BalanceScope, QuotaSource};

    let app_both = Router::new()
        .route(
            "/api/v1/credits",
            get(|| async {
                axum::Json(json!({
                    "data": {"total_credits": 100.0, "total_usage": 40.0}
                }))
            }),
        )
        .route(
            "/api/v1/key",
            get(|| async {
                axum::Json(json!({
                    "data": {
                        "limit": 25.0,
                        "limit_remaining": 15.0,
                        "limit_reset": "monthly",
                        "usage": 10.0,
                        "usage_daily": 2.0,
                        "usage_weekly": 6.0,
                        "usage_monthly": 10.0,
                        "is_free_tier": false,
                        "free_model_daily_requests": {"limit": 50, "used": 5, "remaining": 45}
                    }
                }))
            }),
        );
    let (base, handle) = spawn(app_both).await;
    let probe = HttpQuotaProbe::with_usage_url(
        ProviderPreset::OpenRouter,
        format!("{base}/api/v1/credits"),
    );
    let snap = probe.probe(Some("or-key")).await;
    assert_eq!(snap.availability, QuotaAvailability::Reported);
    assert_eq!(snap.source, Some(QuotaSource::ActiveApi));
    assert_eq!(snap.balance.amount(), Some(60.0));
    assert_eq!(snap.balances.len(), 2);
    assert_eq!(snap.balances[0].scope, BalanceScope::Account);
    assert_eq!(snap.balances[1].scope, BalanceScope::ApiKey);
    assert_eq!(snap.balances[1].remaining, Some(15.0));
    assert_eq!(
        snap.reported_spend.as_ref().and_then(|s| s.daily),
        Some(2.0)
    );
    assert_eq!(snap.windows.len(), 1);
    assert_eq!(
        snap.meta.as_ref().and_then(|m| m.plan.as_deref()),
        Some("paid")
    );
    assert_eq!(
        snap.meta.as_ref().and_then(|m| m.detail_code.as_deref()),
        None
    );
    handle.abort();

    let app_key_only = Router::new()
        .route("/api/v1/credits", get(|| async { StatusCode::FORBIDDEN }))
        .route(
            "/api/v1/key",
            get(|| async {
                axum::Json(json!({
                    "data": {
                        "limit": 20.0,
                        "limit_remaining": 14.0,
                        "usage_daily": 1.5,
                        "is_free_tier": true
                    }
                }))
            }),
        );
    let (base, handle) = spawn(app_key_only).await;
    let probe = HttpQuotaProbe::with_usage_url(
        ProviderPreset::OpenRouter,
        format!("{base}/api/v1/credits"),
    );
    let snap = probe.probe(Some("or-limited")).await;
    assert_eq!(snap.availability, QuotaAvailability::Reported);
    assert_eq!(snap.balance.amount(), None);
    assert_eq!(snap.balances.len(), 1);
    assert_eq!(snap.balances[0].scope, BalanceScope::ApiKey);
    assert_eq!(
        snap.meta.as_ref().and_then(|m| m.detail_code.as_deref()),
        Some("key_scope_only")
    );
    assert_eq!(
        snap.meta.as_ref().and_then(|m| m.plan.as_deref()),
        Some("free")
    );
    handle.abort();

    // When /credits returns 403 and /key carries only metadata (zero metrics), stay Unknown.
    let app_key_metadata_only = Router::new()
        .route("/api/v1/credits", get(|| async { StatusCode::FORBIDDEN }))
        .route(
            "/api/v1/key",
            get(|| async { axum::Json(json!({"data": {"is_free_tier": true}})) }),
        );
    let (base, handle) = spawn(app_key_metadata_only).await;
    let probe = HttpQuotaProbe::with_usage_url(
        ProviderPreset::OpenRouter,
        format!("{base}/api/v1/credits"),
    );
    let snap = probe.probe(Some("or-free-only")).await;
    assert_eq!(snap.availability, QuotaAvailability::Unknown);
    assert_eq!(
        snap.meta.as_ref().and_then(|m| m.detail_code.as_deref()),
        Some("key_scope_only")
    );
    assert_eq!(
        snap.meta.as_ref().and_then(|m| m.plan.as_deref()),
        Some("free")
    );
    handle.abort();
}

#[tokio::test]
async fn opencode_go_sends_org_header_parses_nested_usage_and_billing_fallback() {
    use super::QuotaProbeCredential;

    let seen_org = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let org_state = seen_org.clone();
    let app = Router::new()
        .route(
            "/zen/go/v1/usage",
            get(move |headers: HeaderMap| {
                let org_state = org_state.clone();
                async move {
                    org_state.lock().unwrap().push(
                        headers
                            .get("x-opencode-org-id")
                            .and_then(|v| v.to_str().ok())
                            .map(ToString::to_string),
                    );
                    axum::Json(json!({
                        "usage": {
                            "rolling": {"status": "ok", "percent": 30, "resetsAt": "2026-04-20T18:00:00Z"},
                            "weekly": {"status": "ok", "percent": 50, "resetsAt": "2026-04-27T00:00:00Z"}
                        }
                    }))
                }
            }),
        )
        .route(
            "/console/api/billing/status",
            get(|| async {
                axum::Json(json!({
                    "balanceMicroCents": 2_500_000_000_i64
                }))
            }),
        );
    let (base, handle) = spawn(app).await;
    let probe = HttpQuotaProbe::with_usage_url(
        ProviderPreset::OpenCodeGo,
        format!("{base}/zen/go/v1/usage"),
    );
    let cred = QuotaProbeCredential::bearer("go-oauth").with_header("x-opencode-org-id", "org-42");
    let snap = probe.probe_with_credential(Some(&cred)).await;
    assert_eq!(snap.availability, QuotaAvailability::Reported);
    assert_eq!(snap.windows.len(), 2);
    assert_eq!(snap.windows[0].id, "rolling");
    assert_eq!(snap.windows[0].remaining, Some(70.0));
    assert_eq!(snap.balance.amount(), Some(25.0));
    assert_eq!(
        seen_org.lock().unwrap().as_slice(),
        [Some("org-42".to_string())]
    );
    handle.abort();
}

#[tokio::test]
async fn opencode_zen_skips_public_and_probes_paid_billing_with_403_degradation() {
    use super::{BalanceInfo, QuotaProbeCredential, QuotaSource};

    let hits = Arc::new(Mutex::new(0usize));
    let hits_clone = hits.clone();
    let app = Router::new().route(
        "/console/api/billing/status",
        get(move |headers: HeaderMap| {
            let hits_clone = hits_clone.clone();
            async move {
                *hits_clone.lock().unwrap() += 1;
                if headers.get("authorization").and_then(|v| v.to_str().ok())
                    == Some("Bearer forbidden-key")
                {
                    return (
                        StatusCode::FORBIDDEN,
                        axum::Json(json!({"error": "denied"})),
                    );
                }
                assert_eq!(
                    headers
                        .get("x-opencode-org-id")
                        .and_then(|v| v.to_str().ok()),
                    Some("org-zen")
                );
                (
                    StatusCode::OK,
                    axum::Json(json!({
                        "availableMicroCents": "3250000000",
                        "creditLimitMicroCents": "5000000000"
                    })),
                )
            }
        }),
    );
    let (base, handle) = spawn(app).await;
    let probe = HttpQuotaProbe::with_usage_url(
        ProviderPreset::OpenCodeZen,
        format!("{base}/console/api/billing/status"),
    );

    let public_snap = probe.probe(Some("public")).await;
    assert_eq!(*hits.lock().unwrap(), 0, "public key must skip HTTP probe");
    assert_eq!(public_snap.availability, QuotaAvailability::Unknown);
    assert_eq!(public_snap.balance, BalanceInfo::None);
    assert_eq!(public_snap.source, Some(QuotaSource::Unsupported));
    assert_eq!(
        public_snap.meta.as_ref().and_then(|m| m.plan.as_deref()),
        Some("free")
    );

    let paid_cred =
        QuotaProbeCredential::bearer("zen-oauth").with_header("x-opencode-org-id", "org-zen");
    let paid_snap = probe.probe_with_credential(Some(&paid_cred)).await;
    assert_eq!(paid_snap.availability, QuotaAvailability::Reported);
    assert_eq!(paid_snap.balance.amount(), Some(32.5));
    assert_eq!(paid_snap.balances[0].limit, Some(50.0));

    let forbidden_snap = probe.probe(Some("forbidden-key")).await;
    assert_eq!(forbidden_snap.availability, QuotaAvailability::Unknown);
    assert_eq!(forbidden_snap.source, Some(QuotaSource::Unsupported));
    handle.abort();
}

#[tokio::test]
async fn custom_endpoint_host_matching_and_admin_cost_probes_work() {
    use super::probe::{
        CustomEndpointKind, match_anthropic_admin_origin, match_custom_endpoint,
        match_openai_admin_origin, probe_anthropic_admin_costs_with_url,
        probe_custom_endpoint_with_url, probe_openai_admin_costs_with_url,
    };
    use super::{
        QuotaProbeCredential, probe_anthropic_admin_costs, probe_custom_endpoint_quota,
        probe_openai_admin_costs, unix_timestamp,
    };

    assert!(match_custom_endpoint("https://api.moonshot.cn/v1").is_some());
    assert!(match_custom_endpoint("https://api.moonshot.ai/v1").is_some());
    assert!(match_custom_endpoint("https://api.siliconflow.cn/v1").is_some());
    assert!(match_custom_endpoint("https://api.siliconflow.com/v1").is_some());
    for rejected in [
        "http://api.moonshot.cn/v1",
        "https://api.moonshot.cn.evil.test/v1",
        "https://api.moonshot.cn:8443/v1",
        "https://user@api.moonshot.cn/v1",
        "https://api.example.com/v1",
    ] {
        assert!(match_custom_endpoint(rejected).is_none(), "{rejected}");
    }

    assert_eq!(
        match_openai_admin_origin("https://api.openai.com/v1").map(String::from),
        Some("https://api.openai.com/v1/organization/costs".to_string())
    );
    assert_eq!(
        match_anthropic_admin_origin("https://api.anthropic.com").map(String::from),
        Some("https://api.anthropic.com/v1/organizations/cost_report".to_string())
    );
    for rejected in [
        "http://api.openai.com/v1",
        "https://api.openai.com.evil.test/v1",
        "https://api.openai.com:8443/v1",
        "https://user@api.openai.com/v1",
        "http://127.0.0.1:8080/v1",
    ] {
        assert!(match_openai_admin_origin(rejected).is_none(), "{rejected}");
    }
    for rejected in [
        "http://api.anthropic.com",
        "https://api.anthropic.com.evil.test",
        "https://api.anthropic.com:8443",
        "https://user@api.anthropic.com",
        "http://127.0.0.1:8080",
    ] {
        assert!(
            match_anthropic_admin_origin(rejected).is_none(),
            "{rejected}"
        );
    }

    assert!(
        probe_custom_endpoint_quota("https://api.example.com/v1", None)
            .await
            .is_none()
    );

    let now = unix_timestamp();
    let today_utc_start = now - now.rem_euclid(86_400);
    let tomorrow_utc_start = today_utc_start + 86_400;
    let yesterday_utc_start = today_utc_start - 86_400;
    let expected_ending_at = super::format_rfc3339_utc(tomorrow_utc_start);
    let redirect_target_hits = Arc::new(Mutex::new(0usize));
    let redirect_hits_clone = redirect_target_hits.clone();
    let app = Router::new()
        .route(
            "/v1/users/me/balance",
            get(|| async {
                axum::Json(json!({
                    "data": {"available_balance": 88.5, "cash_balance": 80.0, "voucher_balance": 8.5}
                }))
            }),
        )
        .route(
            "/v1/user/info",
            get(|| async {
                axum::Json(json!({
                    "data": {"balance": "5.0", "chargeBalance": "20.0", "totalBalance": "25.0"}
                }))
            }),
        )
        .route(
            "/v1/organization/costs",
            get(move |headers: HeaderMap| async move {
                assert_eq!(
                    headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok()),
                    Some("Bearer sk-admin-openai")
                );
                axum::Json(json!({
                    "data": [{
                        "start_time": today_utc_start,
                        "end_time": tomorrow_utc_start,
                        "results": [{"amount": {"value": 3.75, "currency": "usd"}}]
                    }]
                }))
            }),
        )
        .route(
            "/v1/organizations/cost_report",
            get(move |headers: HeaderMap, RawQuery(query): RawQuery| {
                let expected_ending_at = expected_ending_at.clone();
                async move {
                    assert_eq!(
                        headers.get("x-api-key").and_then(|v| v.to_str().ok()),
                        Some("sk-ant-admin")
                    );
                    assert_eq!(
                        headers
                            .get("anthropic-version")
                            .and_then(|v| v.to_str().ok()),
                        Some("2023-06-01")
                    );
                    let parsed_url = reqwest::Url::parse(&format!(
                        "http://localhost/?{}",
                        query.as_deref().unwrap_or("")
                    ))
                    .expect("valid query string");
                    let parsed_query: std::collections::HashMap<String, String> = parsed_url
                        .query_pairs()
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect();
                    assert_eq!(parsed_query.get("limit").map(String::as_str), Some("31"));
                    assert_eq!(
                        parsed_query.get("bucket_width").map(String::as_str),
                        Some("1d")
                    );
                    assert!(
                        parsed_query
                            .get("starting_at")
                            .is_some_and(|ts| ts.ends_with("T00:00:00Z")),
                        "expected UTC-midnight starting_at: {parsed_query:?}"
                    );
                    assert_eq!(
                        parsed_query.get("ending_at").map(String::as_str),
                        Some(expected_ending_at.as_str()),
                        "expected next UTC midnight ending_at so today's bucket is included"
                    );
                    axum::Json(json!({
                        "data": [
                            {
                                "starting_at": super::format_rfc3339_utc(yesterday_utc_start),
                                "ending_at": super::format_rfc3339_utc(today_utc_start),
                                "results": [{"currency": "USD", "amount": "150.00"}]
                            },
                            {
                                "starting_at": super::format_rfc3339_utc(today_utc_start),
                                "ending_at": super::format_rfc3339_utc(tomorrow_utc_start),
                                "results": [{"currency": "USD", "amount": "425.00"}]
                            }
                        ]
                    }))
                }
            }),
        )
        .route(
            "/redirect-me",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [(axum::http::header::LOCATION, "/redirect-target")],
                )
            }),
        )
        .route(
            "/redirect-target",
            get(move || {
                let hits = redirect_hits_clone.clone();
                async move {
                    *hits.lock().unwrap() += 1;
                    axum::Json(json!({"balance_infos": [{"currency": "USD", "total_balance": "99"}]}))
                }
            }),
        );
    let (base, handle) = spawn(app).await;

    // Non-official localhost base URL must be rejected by public admin cost probes without HTTP traffic.
    assert!(
        probe_openai_admin_costs(&format!("{base}/v1"), "sk-admin-openai")
            .await
            .is_none()
    );
    assert!(
        probe_anthropic_admin_costs(&base, "sk-ant-admin")
            .await
            .is_none()
    );

    // HttpQuotaProbe and all custom/admin probe helpers must enforce Policy::none() on 30x redirects.
    let redirect_probe =
        HttpQuotaProbe::with_usage_url(ProviderPreset::DeepSeek, format!("{base}/redirect-me"));
    let redirect_snap = redirect_probe.probe(Some("secret-key")).await;
    assert_eq!(redirect_snap.availability, QuotaAvailability::Unavailable);
    let redirect_url = reqwest::Url::parse(&format!("{base}/redirect-me")).unwrap();
    let custom_redirect = probe_custom_endpoint_with_url(
        redirect_url.clone(),
        CustomEndpointKind::MoonshotAi,
        Some(&QuotaProbeCredential::bearer("sk-moon")),
    )
    .await;
    assert_eq!(custom_redirect.availability, QuotaAvailability::Unknown);
    assert!(
        probe_openai_admin_costs_with_url(redirect_url.clone(), "sk-admin-openai")
            .await
            .is_none()
    );
    assert!(
        probe_anthropic_admin_costs_with_url(redirect_url, "sk-ant-admin")
            .await
            .is_none()
    );
    assert_eq!(*redirect_target_hits.lock().unwrap(), 0);

    let moon_url = reqwest::Url::parse(&format!("{base}/v1/users/me/balance")).unwrap();
    let moon_snap = probe_custom_endpoint_with_url(
        moon_url,
        CustomEndpointKind::MoonshotAi,
        Some(&QuotaProbeCredential::bearer("sk-moon")),
    )
    .await;
    assert_eq!(moon_snap.availability, QuotaAvailability::Reported);
    assert_eq!(moon_snap.balance.amount(), Some(88.5));
    assert_eq!(moon_snap.balance.currency(), Some("USD"));

    let sf_url = reqwest::Url::parse(&format!("{base}/v1/user/info")).unwrap();
    let sf_snap = probe_custom_endpoint_with_url(
        sf_url,
        CustomEndpointKind::SiliconFlowCn,
        Some(&QuotaProbeCredential::bearer("sk-sf")),
    )
    .await;
    assert_eq!(sf_snap.balance.amount(), Some(25.0));
    assert_eq!(sf_snap.balance.currency(), Some("CNY"));

    let openai_url = reqwest::Url::parse(&format!("{base}/v1/organization/costs")).unwrap();
    let openai_spend = probe_openai_admin_costs_with_url(openai_url, "sk-admin-openai")
        .await
        .expect("openai admin spend");
    assert_eq!(openai_spend.daily, Some(3.75));
    assert_eq!(openai_spend.total, Some(3.75));

    let anthropic_url =
        reqwest::Url::parse(&format!("{base}/v1/organizations/cost_report")).unwrap();
    let anthropic_spend = probe_anthropic_admin_costs_with_url(anthropic_url, "sk-ant-admin")
        .await
        .expect("anthropic admin spend");
    assert_eq!(anthropic_spend.daily, Some(4.25));
    assert_eq!(anthropic_spend.weekly, Some(5.75));
    assert_eq!(anthropic_spend.total, Some(5.75));
    handle.abort();
}
