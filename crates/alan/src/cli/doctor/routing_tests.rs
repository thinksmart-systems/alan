use super::routing::{inspect_auth_store, inspect_routing};
use alan_os_host::{HostStorePaths, SystemStorePaths};

fn stores() -> (tempfile::TempDir, SystemStorePaths, HostStorePaths) {
    let dir = tempfile::tempdir().unwrap();
    let system = SystemStorePaths::from_root(&dir.path().join("System Store")).unwrap();
    let host = HostStorePaths::from_root(&dir.path().join("Host Store")).unwrap();
    (dir, system, host)
}

fn connections_dir(system: &SystemStorePaths) -> std::path::PathBuf {
    system.connection_bindings().unwrap().directory().unwrap()
}

#[test]
fn auth_store_schema_detects_v1_v2_without_writing() {
    let (_dir, _system, host) = stores();
    std::fs::create_dir_all(host.managed_auth.parent().unwrap()).unwrap();

    std::fs::write(&host.managed_auth, r#"{"version":2}"#).unwrap();
    let v2 = inspect_auth_store(&host);
    assert_eq!(v2.schema, "v2");
    assert_eq!(v2.version, 2);
    assert_eq!(v2.chatgpt_accounts, 0);

    std::fs::write(&host.managed_auth, r#"{"version":1}"#).unwrap();
    let v1 = inspect_auth_store(&host);
    assert!(v1.schema.starts_with("v1"));
    assert_eq!(v1.version, 1);
    // Inspection must not migrate or create files.
    assert_eq!(
        std::fs::read_to_string(&host.managed_auth).unwrap(),
        r#"{"version":1}"#
    );
}

#[test]
fn routing_diagnostics_report_pool_health_roles_and_cooldowns() {
    let (_dir, system, _host) = stores();
    let dir = connections_dir(&system);
    std::fs::create_dir_all(dir.join("pools")).unwrap();
    std::fs::create_dir_all(dir.join("runtime")).unwrap();
    std::fs::write(
        dir.join("pools/coding.toml"),
        r#"
version = 1
id = "coding"
strategy = "quota_aware"
cross_model_fallback = true

[[candidates]]
account = "acc1"
model = "gpt-5.4"

[[candidates]]
account = "acc2"
model = "gpt-5.4"
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("roles.toml"),
        r#"
version = 1

[system1]
target = "pools/coding"
"#,
    )
    .unwrap();
    let future = chrono::Utc::now().timestamp() + 300;
    std::fs::write(
        dir.join("runtime/cooldowns.json"),
        serde_json::json!({
            "acc2": {"kind": "rate_limited", "until_unix": future, "reason": "429"}
        })
        .to_string(),
    )
    .unwrap();

    let report = inspect_routing(&system);
    assert!(report.exists);
    assert!(report.error.is_none());
    assert_eq!(report.pools.len(), 1);
    let pool = &report.pools[0];
    assert_eq!(pool.id, "coding");
    assert_eq!(pool.strategy, "quota_aware");
    assert_eq!(pool.candidates, 2);
    assert_eq!(pool.healthy_candidates, 1);
    assert_eq!(pool.cooling_candidates, 1);
    assert!(pool.cross_model_fallback);
    assert_eq!(pool.candidate_details.len(), 2);
    assert!(!pool.candidate_details[0].cooling);
    assert!(pool.candidate_details[1].cooling);
    assert_eq!(report.roles.default, None);
    assert_eq!(report.roles.default_reasoning_effort, None);
    assert_eq!(report.roles.system1.as_deref(), Some("pools/coding"));
    assert_eq!(report.roles.system1_reasoning_effort, None);
    assert_eq!(report.roles.system2, None);
    assert_eq!(report.roles.system2_reasoning_effort, None);
    assert_eq!(report.cooldowns.len(), 1);
    assert_eq!(report.cooldowns[0].account, "acc2");
    assert_eq!(report.cooldowns[0].kind, "rate_limited");

    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("token"));
    assert!(!json.contains("secret"));
}

#[test]
fn routing_diagnostics_and_human_report_expose_role_and_candidate_efforts() {
    use crate::cli::doctor::{collect_diagnostics_at, format_human_report};
    use alan_agent_protocol::ReasoningEffort;

    let (_dir, system, host) = stores();
    let dir = connections_dir(&system);
    std::fs::create_dir_all(&system.root).unwrap();
    std::fs::create_dir_all(&host.credentials).unwrap();
    std::fs::create_dir_all(dir.join("pools")).unwrap();
    std::fs::create_dir_all(dir.join("runtime")).unwrap();
    std::fs::write(
        dir.join("pools/system1-fallback.toml"),
        r#"
version = 1
id = "system1-fallback"
strategy = "ordered"
cross_model_fallback = true

[[candidates]]
account = "chatgpt-main"
model = "gpt-6.2-sol"
reasoning_effort = "low"

[[candidates]]
account = "commandcode-main"
model = "deepseek/deepseek-v4.1-flash"
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("roles.toml"),
        r#"
version = 1

[default]
target = "accounts/chatgpt-main/call/gpt-6.2-sol"
reasoning_effort = "high"

[system1]
target = "pools/system1-fallback"
reasoning_effort = "low"
"#,
    )
    .unwrap();
    let future = chrono::Utc::now().timestamp() + 300;
    std::fs::write(
        dir.join("runtime/cooldowns.json"),
        serde_json::json!({
            "commandcode-main": {"kind": "rate_limited", "until_unix": future, "reason": "429"}
        })
        .to_string(),
    )
    .unwrap();

    let report = collect_diagnostics_at(None, &system, &host, "seatbelt".to_string(), None, false);
    assert_eq!(
        report.routing.roles.default.as_deref(),
        Some("accounts/chatgpt-main/call/gpt-6.2-sol")
    );
    assert_eq!(
        report.routing.roles.default_reasoning_effort,
        Some(ReasoningEffort::High)
    );
    assert_eq!(
        report.routing.roles.system1.as_deref(),
        Some("pools/system1-fallback")
    );
    assert_eq!(
        report.routing.roles.system1_reasoning_effort,
        Some(ReasoningEffort::Low)
    );
    assert_eq!(report.routing.roles.system2, None);
    assert_eq!(report.routing.roles.system2_reasoning_effort, None);

    let pool = &report.routing.pools[0];
    assert_eq!(pool.candidate_details.len(), 2);
    assert_eq!(pool.candidate_details[0].account, "chatgpt-main");
    assert_eq!(pool.candidate_details[0].model, "gpt-6.2-sol");
    assert_eq!(
        pool.candidate_details[0].reasoning_effort,
        Some(ReasoningEffort::Low)
    );
    assert!(!pool.candidate_details[0].cooling);
    assert_eq!(pool.candidate_details[1].account, "commandcode-main");
    assert_eq!(
        pool.candidate_details[1].model,
        "deepseek/deepseek-v4.1-flash"
    );
    assert_eq!(pool.candidate_details[1].reasoning_effort, None);
    assert!(pool.candidate_details[1].cooling);

    let json: serde_json::Value = serde_json::to_value(&report).unwrap();
    assert_eq!(json["routing"]["roles"]["default_reasoning_effort"], "high");
    assert_eq!(json["routing"]["roles"]["system1_reasoning_effort"], "low");
    assert!(
        json["routing"]["roles"]
            .get("system2_reasoning_effort")
            .is_none()
    );
    assert_eq!(
        json["routing"]["pools"][0]["candidate_details"][0]["reasoning_effort"],
        "low"
    );
    assert!(
        json["routing"]["pools"][0]["candidate_details"][1]
            .get("reasoning_effort")
            .is_none()
    );

    let human = format_human_report(&report);
    assert!(
        human.contains("candidate: chatgpt-main/gpt-6.2-sol@low"),
        "{human}"
    );
    assert!(
        human.contains("candidate: commandcode-main/deepseek/deepseek-v4.1-flash (cooling)"),
        "{human}"
    );
    assert!(
        human.contains("role default  accounts/chatgpt-main/call/gpt-6.2-sol (effort=high)"),
        "{human}"
    );
    assert!(
        human.contains("role system1  pools/system1-fallback (effort=low)"),
        "{human}"
    );
    assert!(human.contains("role system2  (unbound)"), "{human}");
}

#[test]
fn routing_diagnostics_report_malformed_store() {
    let (_dir, system, _host) = stores();
    let dir = connections_dir(&system);
    std::fs::create_dir_all(dir.join("pools")).unwrap();
    std::fs::write(dir.join("pools/broken.toml"), "not toml").unwrap();

    let report = inspect_routing(&system);
    assert!(report.pools.is_empty());
    assert!(report.cooldowns.is_empty());
    assert!(
        report
            .error
            .as_deref()
            .unwrap()
            .contains("invalid pool document")
    );
    assert_eq!(report.roles.default, None);
}
