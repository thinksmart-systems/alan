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
    assert_eq!(
        restarted.restore_cooldowns(),
        1,
        "active cooldown remains restorable"
    );
    assert!(!store.read_cooldowns().contains_key("acc-old"));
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

#[tokio::test]
async fn worker_shutdown_preserves_other_invocations_cooldowns() {
    let temp = tempfile::tempdir().unwrap();
    let bindings =
        crate::ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let a = crate::ConnectionService::open(&bindings).unwrap();
    let b = crate::ConnectionService::open(&bindings).unwrap();
    let llmfs_a = live_llmfs_with_account("acct_a");
    let llmfs_b = live_llmfs_with_account("acct_b");
    a.start_quota_worker(llmfs_a.clone());
    b.start_quota_worker(llmfs_b);

    llmfs_a.record_cooldown(
        "acct_a",
        ProviderFailureKind::RateLimited,
        Duration::from_secs(60),
        "stream_error:rate_limit",
    );
    a.shutdown_quota_worker().await.unwrap();
    let store = a.store.as_ref().unwrap();
    assert!(store.read_cooldowns().contains_key("acct_a"));

    b.shutdown_quota_worker().await.unwrap();
    assert!(
        store.read_cooldowns().contains_key("acct_a"),
        "B must preserve A's active cooldown"
    );

    a.start_quota_worker(llmfs_a.clone());
    let shell = Shell::new(InProcessTransport::new(llmfs_a));
    shell
        .write("/accounts/acct_a/ctl", b"clear-cooldown")
        .await
        .unwrap();
    a.shutdown_quota_worker().await.unwrap();
    assert!(!store.read_cooldowns().contains_key("acct_a"));
}

#[tokio::test]
async fn clearing_a_restored_cooldown_prevents_stale_worker_from_republishing_it() {
    let temp = tempfile::tempdir().unwrap();
    let bindings =
        crate::ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let a = crate::ConnectionService::open(&bindings).unwrap();
    let b = crate::ConnectionService::open(&bindings).unwrap();
    let llmfs_a = live_llmfs_with_account("acct");
    a.start_quota_worker(llmfs_a.clone());
    llmfs_a.record_cooldown(
        "acct",
        ProviderFailureKind::RateLimited,
        Duration::from_secs(60),
        "stream_error:rate_limit",
    );
    a.shutdown_quota_worker().await.unwrap();

    let llmfs_b = live_llmfs_with_account("acct");
    let store = a.store.as_ref().unwrap().clone();
    let restored = QuotaRefresher::new(Some(store.clone()), llmfs_b.clone());
    assert_eq!(restored.restore_cooldowns(), 1);
    b.start_quota_worker(llmfs_b);

    a.start_quota_worker(llmfs_a.clone());
    let shell = Shell::new(InProcessTransport::new(llmfs_a));
    shell
        .write("/accounts/acct/ctl", b"clear-cooldown")
        .await
        .unwrap();
    a.shutdown_quota_worker().await.unwrap();
    assert!(store.read_cooldowns().is_empty());
    b.shutdown_quota_worker().await.unwrap();
    assert!(store.read_cooldowns().is_empty());
}

#[test]
fn cooldown_merge_keeps_longer_deadlines_and_respects_the_clear_time() {
    let temp = tempfile::tempdir().unwrap();
    let store_a = store_for(&temp);
    let store_b = store_for(&temp);
    let clear_time = SystemTime::now() - Duration::from_secs(2);
    let now = unix_timestamp();
    let update = |account: &str, timestamp, remaining, kind: &str| {
        [(
            account.to_string(),
            StoredCooldown {
                record: CooldownRecord {
                    kind: kind.into(),
                    until_unix: now + remaining,
                    reason: kind.into(),
                },
                recorded_at: Some(timestamp),
            },
        )]
        .into()
    };
    let stale = update(
        "acct",
        clear_time - Duration::from_secs(1),
        100,
        "rate_limited",
    );
    let newer = update(
        "acct",
        clear_time + Duration::from_secs(1),
        200,
        "auth_failed",
    );
    let other = update("unrelated", clear_time, 60, "rate_limited");
    let clears = [("acct".to_string(), clear_time)].into();

    store_a
        .reconcile_cooldowns(&stale, &CooldownClears::new())
        .unwrap();
    store_b
        .reconcile_cooldowns(&other, &CooldownClears::new())
        .unwrap();
    store_b
        .reconcile_cooldowns(&newer, &CooldownClears::new())
        .unwrap();
    store_a
        .reconcile_cooldowns(&stale, &CooldownClears::new())
        .unwrap();
    let active = store_a.read_cooldowns();
    assert_eq!(active["acct"].until_unix, now + 200);
    assert_eq!(active["acct"].kind, "auth_failed");

    // B published a newer cooldown after A issued its clear, before A flushed it.
    assert!(
        store_a
            .reconcile_cooldowns(&Default::default(), &clears)
            .unwrap()
            .is_empty()
    );
    assert_eq!(store_a.read_cooldowns(), active);
    assert_eq!(
        store_a.clear_runtime_cooldowns(&["acct".into()]).unwrap(),
        ["acct"]
    );
    // A delayed pre-clear write must not restore the cleared account.
    store_b
        .reconcile_cooldowns(&newer, &CooldownClears::new())
        .unwrap();
    let active = store_b.read_cooldowns();
    assert!(!active.contains_key("acct"));
    assert_eq!(active["unrelated"].until_unix, now + 60);
}

#[test]
fn shared_quota_updates_preserve_unrelated_accounts() {
    let temp = tempfile::tempdir().unwrap();
    let ready = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for id in ["acct_a", "acct_b"] {
            let store = store_for(&temp);
            let ready = &ready;
            scope.spawn(move || {
                let refresher = QuotaRefresher::new(Some(store), live_llmfs_with_account(id));
                ready.wait();
                refresher
                    .record_quota(
                        id,
                        AccountQuotaSnapshot::unknown(ProviderPreset::OpenRouter),
                    )
                    .unwrap();
            });
        }
    });
    let quotas = store_for(&temp).read_quotas();
    assert_eq!(
        quotas.keys().map(String::as_str).collect::<Vec<_>>(),
        ["acct_a", "acct_b"]
    );
}
