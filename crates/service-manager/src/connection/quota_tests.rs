//! Runtime quota/cooldown projection tests (Slice 4.2).

use std::sync::Arc;

use alan_ap::InProcessTransport;
use alan_kernel::{Access, MountFs, Namespace};
use alan_llm::quota::{AccountQuotaSnapshot, BalanceInfo, QuotaUnit, QuotaWindow, unix_timestamp};
use alan_llm::routing::ProviderPreset;
use alan_shell::Shell;

use super::*;

fn store_for(temp: &tempfile::TempDir) -> ConnectionStore {
    ConnectionStore::root_for(&temp.path().join("connections.toml")).unwrap()
}

fn live_llmfs_with_account(account: &str) -> Arc<alan_llmfs::LlmFs> {
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    llmfs.register_account(
        account,
        Some(ProviderPreset::OpenRouter),
        None,
        Some("https://openrouter.ai/api/v1".to_string()),
        Some("openrouter-main".to_string()),
        Vec::new(),
    );
    llmfs
}

async fn read_llmfs_json(llmfs: &Arc<alan_llmfs::LlmFs>, path: &str) -> serde_json::Value {
    let mut ns = Namespace::new();
    ns.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs.clone()),
        Access::ReadOnly,
    );
    let shell = Shell::new(InProcessTransport::new(Arc::new(MountFs::new(ns))));
    serde_json::from_slice(&shell.cat(path).await.unwrap()).unwrap()
}

#[test]
fn record_quota_persists_sanitized_snapshot_and_projects_into_llmfs() {
    let temp = tempfile::tempdir().unwrap();
    let store = store_for(&temp);
    let llmfs = live_llmfs_with_account("openrouter-main");
    let refresher = QuotaRefresher::new(Some(store.clone()), llmfs);

    let snapshot = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenRouter,
        vec![QuotaWindow {
            id: "credits".into(),
            unit: QuotaUnit::Currency,
            limit: None,
            used: None,
            remaining: Some(12.5),
            resets_at_unix: None,
        }],
        BalanceInfo::reported(12.5, "USD"),
    );
    let projected = refresher.record_quota("openrouter-main", snapshot).unwrap();
    assert!(projected, "live account projection applied");

    let persisted = store.read_quotas();
    let entry = persisted.get("openrouter-main").expect("persisted quota");
    assert_eq!(entry["preset"], "openrouter");
    assert_eq!(entry["balance"]["amount"], 12.5);
    let raw = std::fs::read_to_string(store.quotas_path()).unwrap();
    assert!(!raw.contains("sk-"), "no secret bytes under runtime/");
}

#[tokio::test]
async fn cooldowns_persist_and_restore_into_llmfs_across_restart() {
    let temp = tempfile::tempdir().unwrap();
    let store = store_for(&temp);
    let now = unix_timestamp();

    let mut records = std::collections::BTreeMap::new();
    records.insert(
        "acc-cooled".to_string(),
        CooldownRecord {
            kind: "rate_limited".to_string(),
            until_unix: now + 60,
            reason: "rate limit".to_string(),
        },
    );
    let refresher = QuotaRefresher::new(Some(store.clone()), Arc::new(alan_llmfs::LlmFs::new()));
    refresher.persist_cooldowns(&records).unwrap();
    assert!(store.cooldowns_path().is_file());

    // A restarted instance restores the still-active cooldown into LlmFs.
    let llmfs = live_llmfs_with_account("acc-cooled");
    let restarted = QuotaRefresher::new(Some(store.clone()), llmfs.clone());
    assert_eq!(restarted.restore_cooldowns(), 1, "active cooldown restored");
    let cooldown = read_llmfs_json(&llmfs, "/mnt/llm/accounts/acc-cooled/cooldown").await;
    assert_eq!(cooldown["cooldown"]["active"], true);
    assert_eq!(cooldown["cooldown"]["kind"], "rate_limited");

    // Expired cooldowns are dropped on restore.
    let mut expired = std::collections::BTreeMap::new();
    expired.insert(
        "acc-old".to_string(),
        CooldownRecord {
            kind: "rate_limited".to_string(),
            until_unix: now - 10,
            reason: "expired".to_string(),
        },
    );
    restarted.persist_cooldowns(&expired).unwrap();
    assert_eq!(restarted.restore_cooldowns(), 0, "expired cooldown dropped");
}

#[tokio::test]
async fn worker_shutdown_flushes_cooldowns_and_joins() {
    let service = crate::ConnectionService::ephemeral().unwrap();
    let llmfs = live_llmfs_with_account("cooling");
    service.start_quota_worker(llmfs.clone());
    llmfs.record_cooldown(
        "cooling",
        alan_llm::ProviderFailureKind::RateLimited,
        Duration::from_secs(60),
        "stream_error:rate_limit",
    );
    service.shutdown_quota_worker().await.unwrap();
    let store = service.store.as_ref().unwrap();
    assert_eq!(store.read_cooldowns()["cooling"].kind, "rate_limited");
    assert!(service.quota_worker.lock().unwrap().is_none());
    let shell = Shell::new(InProcessTransport::new(llmfs));
    assert!(shell.write("/ctl", b"reload").await.is_err());
}
