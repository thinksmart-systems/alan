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
        quota: Some("quota 5h 42%".into()),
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
