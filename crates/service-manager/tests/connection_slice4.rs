//! Slice 4 integration coverage: legacy v1 migration and runtime quota persistence.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use alan_agent_engine::{Config, LlmClient, LlmProvider as ProviderId};
use alan_llm::MockLlmProvider;
use alan_llm::quota::{AccountQuotaSnapshot, BalanceInfo, QuotaUnit, QuotaWindow, unix_timestamp};
use alan_llm::routing::ProviderPreset;
use alan_service_manager::{
    ConnectionCredential, ConnectionProfile, ConnectionService, ConnectionStoreBindings,
    ConnectionsFile, CooldownRecord, CredentialKind, LlmClientFactory,
};
use chrono::Utc;

#[derive(Debug)]
struct MockFactory;

impl LlmClientFactory for MockFactory {
    fn create(
        &self,
        _base: &Config,
        _selected: Option<&str>,
        _connections: &ConnectionsFile,
    ) -> anyhow::Result<LlmClient> {
        Ok(LlmClient::new(MockLlmProvider::new()))
    }
}

fn openrouter_profile() -> ConnectionProfile {
    let now = Utc::now();
    ConnectionProfile {
        provider: ProviderId::OpenRouter,
        label: Some("OpenRouter".to_string()),
        credential_id: Some("openrouter-cred".to_string()),
        created_at: now,
        updated_at: now,
        source: "managed".to_string(),
        settings: BTreeMap::from([("model".to_string(), "moonshotai/kimi-k2.6".to_string())]),
    }
}

fn legacy_aggregate() -> ConnectionsFile {
    let mut file = ConnectionsFile::default();
    file.credentials.insert(
        "openrouter-cred".to_string(),
        ConnectionCredential {
            kind: CredentialKind::SecretString,
            provider_family: ProviderId::OpenRouter,
            label: "OpenRouter".to_string(),
            backend: "host_credential_store".to_string(),
        },
    );
    file.profiles
        .insert("openrouter-main".to_string(), openrouter_profile());
    file.default_profile = Some("openrouter-main".to_string());
    file
}

fn restricted_metadata_path(temp: &tempfile::TempDir) -> PathBuf {
    let metadata = temp
        .path()
        .join("services")
        .join("connections")
        .join("connections.toml");
    std::fs::create_dir_all(metadata.parent().unwrap()).unwrap();
    legacy_aggregate().save_to_path(&metadata).unwrap();
    metadata
}

#[tokio::test]
async fn legacy_v1_connections_migrate_once_into_the_directory_store() {
    let temp = tempfile::tempdir().unwrap();
    let metadata = restricted_metadata_path(&temp);
    let store_root = metadata.parent().unwrap().to_path_buf();

    let service =
        ConnectionService::open(&ConnectionStoreBindings::new(metadata.clone()).unwrap()).unwrap();

    assert!(
        store_root.join("roles.toml").is_file(),
        "roles.toml written"
    );
    assert!(
        store_root
            .join("accounts")
            .join("openrouter-main.toml")
            .is_file(),
        "account file written"
    );
    // Only opaque credential metadata migrates; no secret bytes.
    let account_toml =
        std::fs::read_to_string(store_root.join("accounts").join("openrouter-main.toml")).unwrap();
    assert!(account_toml.contains("openrouter-cred"));
    assert!(!account_toml.contains("sk-"));

    // `default` binds the migrated account call; other roles stay withheld.
    let roles = service.role_bindings();
    assert_eq!(
        roles.default.as_ref().map(|target| target.target.clone()),
        Some("accounts/openrouter-main/call/moonshotai/kimi-k2.6".to_string())
    );
    assert!(roles.system1.is_none());
    assert!(roles.system2.is_none());

    // One-shot: reopening from the same legacy mirror does not rewrite roles.
    let before = std::fs::read(store_root.join("roles.toml")).unwrap();
    let _second =
        ConnectionService::open(&ConnectionStoreBindings::new(metadata).unwrap()).unwrap();
    assert_eq!(
        std::fs::read(store_root.join("roles.toml")).unwrap(),
        before
    );
}

#[tokio::test]
async fn quota_refresh_persists_and_survives_a_restart() {
    let temp = tempfile::tempdir().unwrap();
    let metadata = restricted_metadata_path(&temp);
    let runtime_dir = metadata.parent().unwrap().join("runtime");

    let service =
        ConnectionService::open(&ConnectionStoreBindings::new(metadata.clone()).unwrap()).unwrap();
    service
        .attach_callable_registry(
            Arc::new(alan_llmfs::LlmFs::new()),
            Arc::new(MockFactory),
            Config::default(),
            None,
        )
        .await
        .unwrap();

    let snapshot = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenRouter,
        vec![QuotaWindow {
            id: "credits".to_string(),
            unit: QuotaUnit::Currency,
            limit: None,
            used: None,
            remaining: Some(12.5),
            resets_at_unix: None,
        }],
        BalanceInfo::reported(12.5, "USD"),
    );
    assert!(
        service
            .record_account_quota("openrouter-main", snapshot)
            .await
            .unwrap(),
        "live account projection applied"
    );

    let raw = std::fs::read_to_string(runtime_dir.join("quotas.json")).unwrap();
    assert!(raw.contains("\"preset\": \"openrouter\""));
    assert!(!raw.contains("sk-"), "no secret bytes under runtime/");

    let mut cooldowns = BTreeMap::new();
    cooldowns.insert(
        "openrouter-main".to_string(),
        CooldownRecord {
            kind: "rate_limited".to_string(),
            until_unix: unix_timestamp() + 120,
            reason: "rate limit".to_string(),
        },
    );
    service.persist_runtime_cooldowns(&cooldowns).await.unwrap();
    drop(service);

    // A fresh instance reads the durable quota record and restores cooldowns.
    let restarted =
        ConnectionService::open(&ConnectionStoreBindings::new(metadata).unwrap()).unwrap();
    assert_eq!(
        restarted.runtime_quotas()["openrouter-main"]["preset"],
        "openrouter"
    );
    restarted
        .attach_callable_registry(
            Arc::new(alan_llmfs::LlmFs::new()),
            Arc::new(MockFactory),
            Config::default(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        restarted.restore_runtime_cooldowns().await,
        1,
        "active cooldown restored into the restarted /mnt/llm tree"
    );
}
