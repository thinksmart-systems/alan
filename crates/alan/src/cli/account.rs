//! `alan account`, `alan pool`, and `alan role` surfaces (ADR-0065 §5).
//!
//! These read the directory-backed Connection store
//! (`<connections-dir>/accounts/*.toml`, `pools/*.toml`, `roles.toml`,
//! `runtime/{quotas,cooldowns,affinity}.json`) and the aggregate metadata
//! projection. They never expose secret bytes: only opaque credential
//! references and derived presence booleans.

mod store;

use super::connection::{
    add_connection_profile, connection_profile, display_identifier, load_connections,
    run_connection_add, run_connection_login, run_connection_logout, validated_profile_id,
};
use alan_agent_engine::LlmProvider;
use alan_service_manager::{CredentialKind, ProtocolDriver, ProviderPreset, RoleTarget};
use anyhow::{Context, Result};
use store::{CooldownRecord, PoolDoc, RoutingStore};

fn unix_now() -> i64 {
    chrono::Utc::now().timestamp()
}

// ---------------------------------------------------------------------------
// Accounts
// ---------------------------------------------------------------------------

/// Execute `alan account list`.
pub async fn run_account_list() -> Result<()> {
    let (_, connections) = load_connections().await?;
    if connections.profiles.is_empty() {
        println!("No accounts configured.");
        return Ok(());
    }
    let store = RoutingStore::open()?;
    let quotas = store.read_quotas();
    for (id, profile) in &connections.profiles {
        let model = profile.settings.get("model").cloned().unwrap_or_default();
        let quota = quotas
            .get(id)
            .and_then(|value| value.get("availability"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        println!(
            "{} | provider={} | model={} | credential={} | quota={}{}",
            display_identifier(id),
            profile.provider.as_str(),
            model,
            if profile.credential_id.is_some() {
                "configured"
            } else {
                "unset"
            },
            quota,
            if connections.default_profile.as_deref() == Some(id) {
                " | default"
            } else {
                ""
            }
        );
    }
    Ok(())
}

/// Execute `alan account show <account>`.
pub async fn run_account_show(account_id: &str) -> Result<()> {
    let (_, connections) = load_connections().await?;
    let profile = connection_profile(&connections, account_id)?;
    println!("account: {}", display_identifier(account_id));
    println!("provider: {}", profile.provider.as_str());
    println!(
        "credential: {}",
        if profile.credential_id.is_some() {
            "configured"
        } else {
            "unset"
        }
    );
    if profile.settings.is_empty() {
        println!("settings: none");
    } else {
        let mut keys: Vec<&String> = profile.settings.keys().collect();
        keys.sort();
        println!(
            "settings_keys: {}",
            keys.into_iter().cloned().collect::<Vec<_>>().join(", ")
        );
    }
    let store = RoutingStore::open()?;
    print_quota_summary(account_id, store.read_quotas().get(account_id));
    print_cooldown_summary(account_id, store.read_cooldowns().get(account_id));
    Ok(())
}

/// Execute `alan account add <provider> --account <id>`.
pub async fn run_account_add(
    provider: &str,
    account: Option<String>,
    label: Option<String>,
    settings: &[String],
    make_default: bool,
) -> Result<()> {
    let Some(preset) = ProviderPreset::from_name(provider) else {
        return run_connection_add(provider, account, label, None, settings, make_default).await;
    };
    let mut overrides = super::connection::parse_setting_pairs(settings)?;
    let driver = overrides
        .get("driver")
        .map(|driver| driver.parse())
        .transpose()?
        .unwrap_or(preset.endpoints()[0].driver);
    let base_url = preset.base_url(driver).with_context(|| {
        format!(
            "preset {} does not support driver {driver}",
            preset.as_str()
        )
    })?;
    let provider = match (preset, driver) {
        (ProviderPreset::Chatgpt, _) => LlmProvider::Chatgpt,
        (ProviderPreset::VertexGemini, _) => LlmProvider::GoogleGeminiGenerateContent,
        (ProviderPreset::OpenRouter, ProtocolDriver::OpenAiChat) => LlmProvider::OpenRouter,
        (ProviderPreset::Typesafe, _) => LlmProvider::TypesafeEvaluation,
        (_, ProtocolDriver::OpenAiResponses) => LlmProvider::OpenAiResponses,
        (ProviderPreset::OpenAi, ProtocolDriver::OpenAiChat) => LlmProvider::OpenAiChatCompletions,
        (_, ProtocolDriver::OpenAiChat) => LlmProvider::OpenAiChatCompletionsCompatible,
        (_, ProtocolDriver::AnthropicMessages) => LlmProvider::AnthropicMessages,
        _ => anyhow::bail!(
            "preset {} has no configured adapter for {driver}",
            preset.as_str()
        ),
    };
    if !matches!(
        preset,
        ProviderPreset::VertexGemini | ProviderPreset::Typesafe
    ) {
        overrides
            .entry("base_url".into())
            .or_insert_with(|| base_url.into());
    }
    overrides.insert("preset".into(), preset.as_str().into());
    overrides.insert("driver".into(), driver.as_str().into());
    let settings = alan_service_manager::normalize_profile_settings(provider, &overrides);
    alan_service_manager::validate_profile_settings(provider, &settings)?;
    let account = validated_profile_id(account.as_deref().unwrap_or(preset.as_str()))?;
    add_connection_profile(
        provider,
        account,
        label,
        None,
        settings,
        "managed".into(),
        make_default,
    )
    .await
}

/// Execute `alan account remove <account>`.
pub fn run_account_remove(account_id: &str) -> Result<()> {
    let account_id = validated_profile_id(account_id)?;
    let store = RoutingStore::open()?;
    let host = alan_os_host::HostStorePaths::detect()?;
    let removed_credential =
        store
            .bindings
            .remove_account(&account_id, |credential_id, credential| {
                let remove = || -> Result<()> {
                    match credential.kind {
                        CredentialKind::SecretString => {
                            alan_os_host::SecretStore::from_directory(&host.credentials)?
                                .delete(credential_id)?;
                        }
                        CredentialKind::ManagedOauth => {
                            alan_auth::AuthStorage::new(host.managed_auth.clone())?
                                .remove_chatgpt_auth(credential_id)?;
                        }
                        CredentialKind::AmbientCloudAuth => {
                            alan_auth::AuthStorage::new(host.managed_auth.clone())?
                                .remove_google_auth(credential_id)?;
                        }
                    }
                    Ok(())
                };
                remove().map_err(|_| {
                    // Store parse errors may quote credential material.
                    anyhow::anyhow!(
                        "remove Host credential for account {account_id}: {} store deletion failed",
                        credential.kind.as_str(),
                    )
                })
            })?;
    println!(
        "Removed account {} (credential {}).",
        display_identifier(&account_id),
        if removed_credential {
            "removed"
        } else {
            "retained or shared"
        }
    );
    Ok(())
}

/// Execute `alan account login <account>` for OAuth or API-key credentials.
pub async fn run_account_login(account_id: &str, open_browser: bool) -> Result<()> {
    let (_, connections) = load_connections().await?;
    let profile = connection_profile(&connections, account_id)?;
    let descriptor = alan_service_manager::ConnectionsFile::profile_descriptor(profile.provider);
    if descriptor.supports_browser_login || descriptor.supports_device_login {
        run_connection_login(account_id, open_browser).await?;
        println!(
            "Logged in account {} ({}).",
            display_identifier(account_id),
            profile.provider.as_str()
        );
        return Ok(());
    }
    if descriptor.supports_secret_entry {
        super::connection::run_connection_set_secret(account_id, None).await?;
        println!(
            "Stored API credential for account {} ({}).",
            display_identifier(account_id),
            profile.provider.as_str()
        );
        return Ok(());
    }
    anyhow::bail!(
        "Account `{account_id}` provider `{}` does not accept login credentials",
        profile.provider.as_str()
    )
}

/// Execute `alan account logout <account>`.
pub async fn run_account_logout(account_id: &str) -> Result<()> {
    run_connection_logout(account_id).await
}

/// Execute `alan account quota [<account>] [--refresh]`.
pub async fn run_account_quota(account_id: Option<String>, refresh: bool) -> Result<()> {
    let store = RoutingStore::open()?;
    let quotas = store.read_quotas();
    if refresh {
        request_quota_refresh(account_id.as_deref()).await?;
    }
    let ids = selected_ids(account_id, quotas.keys().cloned().collect());
    if ids.is_empty() {
        println!("No quota snapshots recorded.");
        return Ok(());
    }
    for id in ids {
        print_quota_summary(&id, quotas.get(&id));
    }
    Ok(())
}

async fn request_quota_refresh(account: Option<&str>) -> Result<()> {
    if std::env::var_os(super::host::INSTANCE_RUNTIME_DIR_ENV).is_none() {
        println!(
            "Live quota refresh requires a selected Alan instance. Showing recorded snapshots."
        );
        return Ok(());
    }
    let paths = super::host::explicit_instance_paths()?;
    let root = alan_os_host::LocalAttachment::new(paths)
        .connect()
        .await?
        .root;
    let shell = alan_shell::Shell::new(root);
    let ids = match account {
        Some(id) => vec![validated_profile_id(id)?],
        None => shell.ls("/mnt/llm/accounts").await?,
    };
    for id in ids {
        let id = validated_profile_id(&id)?;
        shell
            .write(&format!("/mnt/llm/accounts/{id}/ctl"), b"refresh-quota\n")
            .await
            .with_context(|| {
                format!("request live quota refresh for {}", display_identifier(&id))
            })?;
        println!(
            "Requested live quota refresh for {}.",
            display_identifier(&id)
        );
    }
    Ok(())
}

/// Execute `alan account cooldown [<account>] [--clear]`.
pub fn run_account_cooldown(account_id: Option<String>, clear: bool) -> Result<()> {
    let store = RoutingStore::open()?;
    let records = store.read_cooldowns();
    if clear {
        let ids: Vec<_> = match account_id.as_deref() {
            Some(id) => vec![validated_profile_id(id)?],
            None => records.keys().cloned().collect(),
        };
        let bindings = alan_os_host::SystemStorePaths::detect()?.connection_bindings()?;
        let removed = bindings.clear_runtime_cooldowns(&ids)?;
        println!(
            "Recorded cooldown clear for {} account(s) ({} active record(s) removed).",
            ids.len(),
            removed.len()
        );
        return Ok(());
    }
    let ids: Vec<String> = match account_id {
        Some(id) => vec![id],
        None => records.keys().cloned().collect(),
    };
    if ids.is_empty() {
        println!("No cooldowns recorded.");
        return Ok(());
    }
    let now = unix_now();
    for id in ids {
        match records.get(&id) {
            Some(record) => print_cooldown_summary(&id, Some(record)),
            None => println!("{}: no active cooldown", display_identifier(&id)),
        }
    }
    if !records.is_empty() {
        let expired = records.values().filter(|r| r.until_unix <= now).count();
        if expired > 0 {
            println!("expired_records: {expired}");
        }
    }
    Ok(())
}

fn print_quota_summary(account_id: &str, snapshot: Option<&serde_json::Value>) {
    let Some(value) = snapshot else {
        println!(
            "{}: quota unknown (no snapshot recorded)",
            display_identifier(account_id)
        );
        return;
    };
    let availability = value
        .get("availability")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    println!("{}: quota {availability}", display_identifier(account_id));
    if let Some(windows) = value.get("windows").and_then(serde_json::Value::as_array) {
        for window in windows {
            let id = window
                .get("id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("?");
            let unit = window
                .get("unit")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unspecified");
            let remaining = json_number(window.get("remaining"));
            let reset = window
                .get("resets_at_unix")
                .and_then(serde_json::Value::as_i64)
                .map(|ts| ts.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            println!("  window {id}: remaining={remaining} unit={unit} reset={reset}");
        }
    }
    match value.get("balance") {
        Some(balance) => {
            let kind = balance
                .get("kind")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            match kind {
                "reported" => println!(
                    "  balance: {} {}",
                    json_number(balance.get("amount")),
                    balance
                        .get("currency")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                ),
                other => println!("  balance: {other}"),
            }
        }
        None => println!("  balance: unknown"),
    }
}

fn print_cooldown_summary(account_id: &str, record: Option<&CooldownRecord>) {
    match record {
        Some(record) => {
            let remaining = record.until_unix.saturating_sub(unix_now()).max(0);
            println!(
                "{}: cooldown kind={} remaining={remaining}s reason={}",
                display_identifier(account_id),
                record.kind,
                record.reason
            );
        }
        None => println!("{}: no active cooldown", display_identifier(account_id)),
    }
}

fn json_number(value: Option<&serde_json::Value>) -> String {
    value
        .and_then(serde_json::Value::as_number)
        .map(ToString::to_string)
        .unwrap_or_else(|| "unknown".to_string())
}

fn selected_ids(requested: Option<String>, known: Vec<String>) -> Vec<String> {
    match requested {
        Some(id) => vec![id],
        None => {
            let mut ids = known;
            ids.sort();
            ids.dedup();
            ids
        }
    }
}

// ---------------------------------------------------------------------------
// Pools
// ---------------------------------------------------------------------------

/// Execute `alan pool list`.
pub fn run_pool_list() -> Result<()> {
    let pools = RoutingStore::open()?.read_pools()?;
    if pools.is_empty() {
        println!("No routing pools configured.");
        return Ok(());
    }
    for pool in pools {
        println!(
            "{} | strategy={} | candidates={} | cross_model_fallback={}",
            display_identifier(&pool.id),
            pool.strategy,
            pool.candidates.len(),
            pool.cross_model_fallback
        );
    }
    Ok(())
}

/// Execute `alan pool show <pool>` / `alan pool status <pool>`.
pub fn run_pool_show(pool_id: &str) -> Result<()> {
    let store = RoutingStore::open()?;
    let pool = store
        .read_pool(pool_id)?
        .ok_or_else(|| anyhow::anyhow!("Unknown routing pool `{pool_id}`"))?;
    print_pool(&pool);
    print_affinity(&store, pool_id);
    Ok(())
}

fn print_pool(pool: &PoolDoc) {
    println!("pool: {}", display_identifier(&pool.id));
    println!("strategy: {}", pool.strategy);
    println!("cross_model_fallback: {}", pool.cross_model_fallback);
    for candidate in &pool.candidates {
        println!(
            "candidate: {}/{}",
            display_identifier(&candidate.account),
            candidate.model
        );
    }
}

fn print_affinity(store: &RoutingStore, pool_id: &str) {
    let affinity = store.read_affinity();
    let entry = affinity.pools.get(pool_id);
    let pin = entry
        .and_then(|entry| entry.pin.as_deref())
        .unwrap_or("none");
    println!("pin: {}", display_identifier(pin));
    if let Some(sticky) = entry.and_then(|entry| entry.sticky.as_deref()) {
        println!("sticky: {}", display_identifier(sticky));
    }
}

/// Execute `alan pool pin <pool> <account>`.
pub fn run_pool_pin(pool_id: &str, account: &str) -> Result<()> {
    let store = RoutingStore::open()?;
    let pool = store
        .read_pool(pool_id)?
        .ok_or_else(|| anyhow::anyhow!("Unknown routing pool `{pool_id}`"))?;
    anyhow::ensure!(
        pool.candidates.iter().any(|c| c.account == account),
        "Account `{account}` is not a candidate of pool `{pool_id}`"
    );
    store.edit_affinity(|affinity| {
        let entry = affinity.pools.entry(pool_id.to_string()).or_default();
        entry.pin = Some(account.to_string());
        entry.updated_by = Some("alan pool pin".into());
    })?;
    println!(
        "Recorded pin for pool {} to {}. New instances load it at startup.",
        display_identifier(pool_id),
        display_identifier(account)
    );
    Ok(())
}

/// Execute `alan pool unpin <pool>`.
pub fn run_pool_unpin(pool_id: &str) -> Result<()> {
    let store = RoutingStore::open()?;
    ensure_pool(&store, pool_id)?;
    store.edit_affinity(|affinity| {
        let entry = affinity.pools.entry(pool_id.to_string()).or_default();
        entry.pin = None;
        entry.updated_by = Some("alan pool unpin".into());
    })?;
    println!(
        "Recorded unpin for pool {}. New instances load it at startup.",
        display_identifier(pool_id)
    );
    Ok(())
}

/// Execute `alan pool clear-affinity <pool>`.
pub fn run_pool_clear_affinity(pool_id: &str) -> Result<()> {
    let store = RoutingStore::open()?;
    ensure_pool(&store, pool_id)?;
    store.edit_affinity(|affinity| {
        affinity.pools.remove(pool_id);
    })?;
    println!(
        "Cleared recorded affinity for pool {}. New instances load it at startup.",
        display_identifier(pool_id)
    );
    Ok(())
}

fn ensure_pool(store: &RoutingStore, pool_id: &str) -> Result<()> {
    anyhow::ensure!(
        store.read_pool(pool_id)?.is_some(),
        "Unknown routing pool `{pool_id}`"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Roles
// ---------------------------------------------------------------------------

fn role_target<'a>(
    roles: &'a alan_service_manager::RolesFile,
    role: &str,
) -> Option<&'a RoleTarget> {
    match role {
        "default" => roles.default.as_ref(),
        "system1" => roles.system1.as_ref(),
        "system2" => roles.system2.as_ref(),
        _ => None,
    }
}

/// Execute `alan role list`.
pub fn run_role_list() -> Result<()> {
    let roles = RoutingStore::open()?.read_roles()?;
    for role in store::ROLES {
        match role_target(&roles, role) {
            Some(target) => println!("{role}: {}", target.target),
            None => println!("{role}: (unbound)"),
        }
    }
    Ok(())
}

/// Execute `alan role set <role> <target>`.
pub fn run_role_set(role: &str, target: &str) -> Result<()> {
    let target = target.trim();
    anyhow::ensure!(!target.is_empty(), "role target must not be empty");
    let store = RoutingStore::open()?;
    let normalized = validate_role_target(&store, target)?;
    store.set_role(role, Some(RoleTarget { target: normalized }))?;
    println!("Recorded role `{role}` -> {target} for new instances.");
    Ok(())
}

/// Execute `alan role clear <role>`.
pub fn run_role_clear(role: &str) -> Result<()> {
    let store = RoutingStore::open()?;
    store.set_role(role, None)?;
    println!("Cleared recorded role `{role}`. New instances withhold this capability.");
    Ok(())
}

fn validate_role_target(store: &RoutingStore, target: &str) -> Result<String> {
    if let Some(rest) = target.strip_prefix("accounts/") {
        let (account, model) = rest.split_once("/call/").ok_or_else(|| {
            anyhow::anyhow!("role target must be `accounts/<account>/call/<model>`")
        })?;
        anyhow::ensure!(
            !account.trim().is_empty() && !model.trim().is_empty(),
            "role target must be `accounts/<account>/call/<model>`"
        );
        anyhow::ensure!(
            store.read_account(account)?.is_some(),
            "Unknown account `{account}` for role target"
        );
        return Ok(RoleTarget::account_call_from_path(account, model).target);
    }
    if let Some(pool) = target.strip_prefix("pools/") {
        anyhow::ensure!(
            !pool.trim().is_empty() && !pool.contains('/'),
            "role target must be `pools/<pool>`"
        );
        anyhow::ensure!(
            store.read_pool(pool)?.is_some(),
            "Unknown routing pool `{pool}` for role target"
        );
        return Ok(target.to_string());
    }
    anyhow::bail!("role target must be `accounts/<account>/call/<model>` or `pools/<pool>`")
}

/// Execute `alan role show <role>` for one binding.
pub fn run_role_show(role: &str) -> Result<()> {
    let store = RoutingStore::open()?;
    let roles = store.read_roles()?;
    match role_target(&roles, role) {
        Some(target) => println!("{role}: {}", target.target),
        None => println!("{role}: (unbound)"),
    }
    Ok(())
}

#[cfg(test)]
#[path = "account/tests.rs"]
mod tests;
