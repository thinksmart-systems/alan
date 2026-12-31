//! Runtime quota/cooldown projection tests (Slice 4.2).

use std::path::PathBuf;
use std::sync::Arc;

use alan_ap::InProcessTransport;
use alan_kernel::{Access, MountFs, Namespace};
use alan_llm::quota::{
    AccountQuotaSnapshot, BalanceInfo, QuotaProbeCredential, QuotaUnit, QuotaWindow, unix_timestamp,
};
use alan_llm::routing::ProviderPreset;
use alan_shell::Shell;
use tokio::sync::Notify;

use super::*;
use crate::ConnectionsFile;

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
            unit: QuotaUnit::Currency,
            remaining: Some(12.5),
            ..QuotaWindow::new("credits")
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

fn openrouter_connections() -> ConnectionsFile {
    toml::from_str(
        r#"
        version = 1
        [profiles.openrouter-main]
        provider = "openrouter"
        credential_id = "router-key"
        [profiles.openrouter-main.settings]
        model = "moonshotai/kimi-k2.6"
        [credentials.router-key]
        kind = "secret_string"
        provider_family = "openrouter"
        label = "OpenRouter"
        backend = "host_credential_store"
        "#,
    )
    .unwrap()
}

struct TestBalanceProbe(ProviderPreset);

#[async_trait::async_trait]
impl QuotaProbe for TestBalanceProbe {
    fn preset(&self) -> ProviderPreset {
        self.0
    }

    async fn probe(&self, credential: Option<&str>) -> AccountQuotaSnapshot {
        assert_eq!(credential, Some("test-quota-key"));
        AccountQuotaSnapshot::reported(self.preset(), vec![], BalanceInfo::reported(74.75, "USD"))
    }
}

#[tokio::test]
async fn default_openrouter_origin_sends_credential_and_records_balance() {
    const ACCOUNT: &str = "openrouter-main";
    let connections = openrouter_connections();
    let snapshot = probe_account_quota(
        &connections,
        ACCOUNT,
        true,
        async |_| Ok(Some(QuotaProbeCredential::bearer("test-quota-key"))),
        |preset| {
            assert_eq!(
                preset.quota_strategy().usage_url(),
                Some("https://openrouter.ai/api/v1/credits")
            );
            TestBalanceProbe(preset)
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(snapshot.balance, BalanceInfo::reported(74.75, "USD"));

    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    bindings
        .reconcile_quotas(BTreeMap::from([(ACCOUNT.into(), snapshot.to_json())]))
        .unwrap();
    assert_eq!(
        store_for(&temp).read_quotas()[ACCOUNT]["balance"]["amount"],
        74.75
    );
}

fn opencode_connections() -> ConnectionsFile {
    toml::from_str(
        r#"
        version = 1
        [profiles.go-main]
        provider = "openai_chat_completions_compatible"
        credential_id = "go-grant"
        [profiles.go-main.settings]
        preset = "opencode_go"
        model = "kimi-k3"
        base_url = "https://opencode.ai/zen/go/v1"
        [credentials.go-grant]
        kind = "managed_oauth"
        provider_family = "openai_chat_completions_compatible"
        label = "OpenCode"
        backend = "host_managed_auth"
        "#,
    )
    .unwrap()
}

#[tokio::test]
async fn opencode_quota_probe_resolves_the_referenced_managed_grant() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("auth.json");
    std::fs::write(
        &path,
        r#"{"version":2,"opencode_accounts":{"go-grant":{
            "access_token":"test-quota-key","refresh_token":"unused",
            "expires_at":"2099-01-01T00:00:00Z","client_id":"opencode-cli",
            "console_url":"https://opencode.ai/console"
        }}}"#,
    )
    .unwrap();
    let connections = opencode_connections();
    let resolved = connections.resolve_profile(Some("go-main")).unwrap();
    let snapshot = probe_account_quota(
        &connections,
        "go-main",
        false,
        async |preset| {
            resolve_account_quota_credential(&resolved, preset, Some(&path), |_| {
                panic!("managed OAuth must not use the secret resolver")
            })
            .await
        },
        TestBalanceProbe,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(snapshot.preset, ProviderPreset::OpenCodeGo);
    assert_eq!(snapshot.balance, BalanceInfo::reported(74.75, "USD"));
}

#[tokio::test]
async fn standalone_managed_quota_refresh_degrades_an_unreadable_auth_store() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let auth = temp.path().join("auth.json");
    std::fs::write(&auth, "invalid auth store").unwrap();
    opencode_connections()
        .save_to_path(&bindings.metadata_path)
        .unwrap();
    let no_secret = |_: &str| panic!("managed OAuth must not use the secret resolver");

    probe_and_persist_account_quotas(&bindings, Some("go-main"), no_secret)
        .await
        .unwrap();
    assert_eq!(
        store_for(&temp).read_quotas()["go-main"]["availability"],
        "unavailable"
    );
    probe_and_persist_account_quotas_with_managed_auth(
        &bindings,
        Some("go-main"),
        Some(&auth),
        no_secret,
    )
    .await
    .unwrap();
    assert_eq!(
        store_for(&temp).read_quotas()["go-main"]["availability"],
        "unavailable"
    );
}

fn quota_sweep_with_expired_opencode_grant(
    temp: &tempfile::TempDir,
) -> (ConnectionStoreBindings, PathBuf) {
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let mut connections = opencode_connections();
    let healthy = openrouter_connections();
    connections.profiles.insert(
        "before-router".into(),
        healthy.profiles["openrouter-main"].clone(),
    );
    connections.profiles.extend(healthy.profiles);
    connections.credentials.extend(healthy.credentials);
    connections.save_to_path(&bindings.metadata_path).unwrap();

    let auth = temp.path().join("auth.json");
    // The expired grant reaches refresh and fails URL validation before any network IO.
    std::fs::write(
        &auth,
        r#"{"version":2,"opencode_accounts":{"go-grant":{
            "access_token":"expired-fixture","refresh_token":"refresh-fixture",
            "expires_at":"2000-01-01T00:00:00Z","client_id":"opencode-cli",
            "console_url":"https://opencode.ai/console?invalid=1"
        }}}"#,
    )
    .unwrap();
    (bindings, auth)
}

#[tokio::test]
async fn standalone_quota_sweep_persists_healthy_accounts_around_failed_opencode_refresh() {
    let temp = tempfile::tempdir().unwrap();
    let (bindings, auth) = quota_sweep_with_expired_opencode_grant(&temp);
    let error = alan_llm::resolve_opencode_oauth_access_token(Some(auth.clone()), "go-grant")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "Invalid OpenCode Console base URL");

    probe_and_persist_quotas(
        &bindings,
        None,
        0,
        Some(&auth),
        |id| {
            assert_eq!(id, "router-key");
            Ok(Some("test-quota-key".into()))
        },
        TestBalanceProbe,
    )
    .await
    .unwrap();
    let snapshots = store_for(&temp).read_quotas();
    assert_eq!(snapshots["go-main"]["availability"], "unavailable");
    assert_eq!(snapshots["before-router"]["balance"]["amount"], 74.75);
    assert_eq!(snapshots["openrouter-main"]["balance"]["amount"], 74.75);
}

#[derive(Debug)]
struct ExpiredOpenCodeQuotaFactory(PathBuf);

impl crate::LlmClientFactory for ExpiredOpenCodeQuotaFactory {
    fn managed_auth_path(&self) -> Option<PathBuf> {
        Some(self.0.clone())
    }

    fn quota_credential(&self, profile: &str, _: &ConnectionsFile) -> Result<Option<String>> {
        assert!(matches!(profile, "before-router" | "openrouter-main"));
        Ok(Some("test-quota-key".into()))
    }

    fn create(
        &self,
        _: &alan_agent_engine::Config,
        _: Option<&str>,
        _: &ConnectionsFile,
    ) -> Result<alan_agent_engine::LlmClient> {
        Ok(alan_agent_engine::LlmClient::new(
            alan_llm::MockLlmProvider::new(),
        ))
    }
}

#[tokio::test]
async fn live_quota_sweep_persists_and_projects_healthy_accounts_after_failed_opencode_refresh() {
    let temp = tempfile::tempdir().unwrap();
    let (bindings, auth) = quota_sweep_with_expired_opencode_grant(&temp);
    let service = crate::ConnectionService::open(&bindings).unwrap();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs.clone(),
            Arc::new(ExpiredOpenCodeQuotaFactory(auth)),
            alan_agent_engine::Config::default(),
            None,
        )
        .await
        .unwrap();
    service.shutdown_quota_worker().await.unwrap();

    service
        .refresh_quotas(None, true, TestBalanceProbe)
        .await
        .unwrap();
    let snapshots = store_for(&temp).read_quotas();
    assert!(!snapshots.contains_key("go-main"));
    assert_eq!(snapshots["openrouter-main"]["balance"]["amount"], 74.75);

    service
        .refresh_quotas(None, false, TestBalanceProbe)
        .await
        .unwrap();
    let snapshots = store_for(&temp).read_quotas();
    assert_eq!(snapshots["go-main"]["availability"], "unavailable");
    for account in ["before-router", "openrouter-main"] {
        assert_eq!(snapshots[account]["balance"]["amount"], 74.75);
    }
    for account in ["go-main", "openrouter-main"] {
        let live = read_llmfs_json(&llmfs, &format!("/mnt/llm/accounts/{account}/quota")).await;
        assert_eq!(live["quota"], snapshots[account]);
    }
}

#[tokio::test]
async fn quota_resolver_errors_degrade_manual_probes_and_skip_automatic_probes() {
    let connections = openrouter_connections();
    for automatic in [false, true] {
        let snapshot = probe_account_quota(
            &connections,
            "openrouter-main",
            automatic,
            async |_| anyhow::bail!("test Host resolver failure"),
            |_| -> TestBalanceProbe { panic!("resolver failure must not create a probe") },
        )
        .await
        .unwrap();
        assert_eq!(
            snapshot.map(|quota| quota.availability),
            (!automatic).then_some(QuotaAvailability::Unavailable)
        );
    }
}

#[test]
fn commandcode_default_endpoint_matches_the_quota_origin() {
    let preset = ProviderPreset::CommandCode;
    let base_url = preset.base_url(preset.preferred_driver()).unwrap();
    let usage_url = preset.quota_strategy().usage_url().unwrap();
    assert_eq!(base_url, "https://api.commandcode.ai/provider/v1");
    assert_eq!(
        usage_url,
        "https://api.commandcode.ai/alpha/billing/credits"
    );
    assert!(same_quota_origin(base_url, usage_url));
}

#[tokio::test]
async fn standalone_quota_refresh_withholds_credential_for_custom_origin() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let mut connections = openrouter_connections();
    connections
        .profiles
        .get_mut("openrouter-main")
        .unwrap()
        .settings
        .insert("base_url".into(), "https://example.test/api/v1".into());
    connections.save_to_path(&bindings.metadata_path).unwrap();
    probe_and_persist_account_quotas(&bindings, Some("openrouter-main"), |_| {
        panic!("a custom origin must not resolve or send its credential")
    })
    .await
    .unwrap();
    assert_eq!(
        store_for(&temp).read_quotas()["openrouter-main"]["availability"],
        "unavailable"
    );
}

#[tokio::test]
async fn a_preset_label_cannot_override_the_adapters_implicit_origin() {
    let mut connections = openrouter_connections();
    let profile = connections.profiles.get_mut("openrouter-main").unwrap();
    profile.provider = alan_agent_engine::LlmProvider::OpenAiChatCompletionsCompatible;
    profile.settings.insert("preset".into(), "deepseek".into());
    let snapshot = probe_account_quota(
        &connections,
        "openrouter-main",
        true,
        async |_| {
            panic!("the DeepSeek preset cannot send a credential for the OpenAI adapter default")
        },
        HttpQuotaProbe::for_preset,
    )
    .await
    .unwrap();
    assert!(snapshot.is_none());
}

#[derive(Debug, Default)]
struct MissingQuotaCredential(Notify);

impl crate::LlmClientFactory for MissingQuotaCredential {
    fn quota_credential(&self, profile: &str, _: &ConnectionsFile) -> Result<Option<String>> {
        assert_eq!(profile, "openrouter-main");
        self.0.notify_one();
        Ok(None)
    }

    fn create(
        &self,
        _: &alan_agent_engine::Config,
        _: Option<&str>,
        _: &ConnectionsFile,
    ) -> Result<alan_agent_engine::LlmClient> {
        Ok(alan_agent_engine::LlmClient::new(
            alan_llm::MockLlmProvider::new(),
        ))
    }
}

#[tokio::test]
async fn startup_and_reload_project_durable_quotas_into_live_accounts() {
    const ACCOUNT: &str = "openrouter-main";
    const QUOTA: &str = "/mnt/llm/accounts/openrouter-main/quota";
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    openrouter_connections()
        .save_to_path(&bindings.metadata_path)
        .unwrap();
    let service = crate::ConnectionService::open(&bindings).unwrap();
    let store = store_for(&temp);
    let before = AccountQuotaSnapshot::unavailable(ProviderPreset::OpenRouter).to_json();
    store.record_quota(ACCOUNT, before.clone()).unwrap();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs.clone(),
            Arc::new(MissingQuotaCredential::default()),
            alan_agent_engine::Config::default(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(read_llmfs_json(&llmfs, QUOTA).await["quota"], before);

    let fresh = AccountQuotaSnapshot {
        captured_at_unix: 1_800_000_000,
        ..AccountQuotaSnapshot::reported(
            ProviderPreset::OpenRouter,
            vec![QuotaWindow {
                unit: QuotaUnit::Requests,
                limit: Some(500.0),
                used: Some(120.0),
                resets_at_unix: Some(1_800_001_000),
                ..QuotaWindow::new("window")
            }],
            BalanceInfo::reported(18.25, "USD"),
        )
    }
    .to_json();
    store.record_quota(ACCOUNT, fresh.clone()).unwrap();
    assert_eq!(read_llmfs_json(&llmfs, QUOTA).await["quota"], before);

    service.reload_connections().await.unwrap();
    assert_eq!(read_llmfs_json(&llmfs, QUOTA).await["quota"], fresh);
}

#[tokio::test]
async fn worker_checks_quota_at_start_and_reload_and_skips_missing_credentials() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    openrouter_connections()
        .save_to_path(&bindings.metadata_path)
        .unwrap();
    let service = crate::ConnectionService::open(&bindings).unwrap();
    let factory = Arc::new(MissingQuotaCredential::default());
    service
        .attach_callable_registry(
            Arc::new(alan_llmfs::LlmFs::new()),
            factory.clone(),
            alan_agent_engine::Config::default(),
            None,
        )
        .await
        .unwrap();
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(1), factory.0.notified())
            .await
            .unwrap();
        assert!(service.runtime_quotas().is_empty());
        service.reload_connections().await.unwrap();
    }
    service.shutdown_quota_worker().await.unwrap();
}

#[tokio::test]
async fn native_login_ready_clears_persisted_and_live_cooldown_for_logged_in_profile_only() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let mut connections = openrouter_connections();
    connections.profiles.insert(
        "chatgpt-main".into(),
        crate::ConnectionProfile {
            provider: alan_agent_engine::LlmProvider::Chatgpt,
            label: Some("ChatGPT".into()),
            credential_id: Some("chatgpt".into()),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            source: "managed".into(),
            settings: BTreeMap::from([
                ("base_url".into(), "https://api.openai.com/v1".into()),
                ("model".into(), "gpt-5.4".into()),
            ]),
        },
    );
    connections.credentials.insert(
        "chatgpt".into(),
        crate::ConnectionCredential {
            kind: crate::CredentialKind::ManagedOauth,
            provider_family: alan_agent_engine::LlmProvider::Chatgpt,
            label: "ChatGPT".into(),
            backend: crate::default_credential_backend(crate::CredentialKind::ManagedOauth).into(),
        },
    );
    connections.save_to_path(&bindings.metadata_path).unwrap();

    // Seed active 1h auth_failed cooldowns for both profiles before login.
    let store = store_for(&temp);
    let now = unix_timestamp();
    let records = BTreeMap::from([
        (
            "chatgpt-main".to_string(),
            CooldownRecord {
                kind: "auth_failed".into(),
                until_unix: now + 3600,
                reason: "stream_error:authentication".into(),
            },
        ),
        (
            "openrouter-main".to_string(),
            CooldownRecord {
                kind: "rate_limited".into(),
                until_unix: now + 60,
                reason: "stream_error:rate_limit".into(),
            },
        ),
    ]);
    QuotaRefresher::new(Some(store.clone()), Arc::new(alan_llmfs::LlmFs::new()))
        .persist_cooldowns(&records)
        .unwrap();

    let service = crate::ConnectionService::open(&bindings).unwrap();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs.clone(),
            Arc::new(MissingQuotaCredential::default()),
            alan_agent_engine::Config::default(),
            None,
        )
        .await
        .unwrap();
    service.shutdown_quota_worker().await.unwrap();
    assert_eq!(
        read_llmfs_json(&llmfs, "/mnt/llm/accounts/chatgpt-main/cooldown").await["cooldown"]["active"],
        true
    );

    let control = Shell::new(InProcessTransport::new(service.file_server()));
    // Failed login must preserve the existing cooldown.
    control
        .write(
            "/ctl",
            br#"{"op":"request_native","request":{"id":"login-fail","profile_id":"chatgpt-main","action":"browser_login"}}"#,
        )
        .await
        .unwrap();
    control
        .write(
            "/native-responses",
            br#"{"request_id":"login-fail","opaque_credential_ref":null,"status":"failed"}"#,
        )
        .await
        .unwrap();
    assert!(store.read_cooldowns().contains_key("chatgpt-main"));

    // Successful login clears chatgpt-main from both cooldowns.json and live LlmFs,
    // leaving unrelated accounts intact.
    control
        .write(
            "/ctl",
            br#"{"op":"request_native","request":{"id":"login-ok","profile_id":"chatgpt-main","action":"browser_login"}}"#,
        )
        .await
        .unwrap();
    control
        .write(
            "/native-responses",
            br#"{"request_id":"login-ok","opaque_credential_ref":"host-managed-auth:chatgpt","status":"ready"}"#,
        )
        .await
        .unwrap();
    let persisted = store.read_cooldowns();
    assert!(!persisted.contains_key("chatgpt-main"));
    assert!(persisted.contains_key("openrouter-main"));
    assert_eq!(
        read_llmfs_json(&llmfs, "/mnt/llm/accounts/chatgpt-main/cooldown").await["cooldown"]["active"],
        false
    );

    // Succeeds cleanly when cooldowns.json is absent.
    let fresh = tempfile::tempdir().unwrap();
    let fresh_bindings =
        ConnectionStoreBindings::new(fresh.path().join("connections.toml")).unwrap();
    connections
        .save_to_path(&fresh_bindings.metadata_path)
        .unwrap();
    let fresh_service = crate::ConnectionService::open(&fresh_bindings).unwrap();
    assert!(!store_for(&fresh).cooldowns_path().exists());
    let fresh_ctl = Shell::new(InProcessTransport::new(fresh_service.file_server()));
    fresh_ctl
        .write(
            "/ctl",
            br#"{"op":"request_native","request":{"id":"fresh-login","profile_id":"chatgpt-main","action":"browser_login"}}"#,
        )
        .await
        .unwrap();
    fresh_ctl
        .write(
            "/native-responses",
            br#"{"request_id":"fresh-login","opaque_credential_ref":"host-managed-auth:chatgpt","status":"ready"}"#,
        )
        .await
        .unwrap();
    assert!(!store_for(&fresh).cooldowns_path().exists());
}
