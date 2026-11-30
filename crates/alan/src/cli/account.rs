//! `alan account`, `alan pool`, and `alan role` surfaces (ADR-0065 §5).
//!
//! These read the directory-backed Connection store
//! (`<connections-dir>/accounts/*.toml`, `pools/*.toml`, `roles.toml`,
//! `runtime/{quotas,cooldowns,affinity}.json`) and the aggregate metadata
//! projection. They never expose secret bytes: only opaque credential
//! references and derived presence booleans.

mod store;

use super::connection::{
    connection_profile, display_identifier, load_connections, run_connection_add,
    run_connection_login, run_connection_logout, secret_store, validated_profile_id,
};
use anyhow::{Context, Result};
use store::{CooldownRecord, PoolDoc, RoleTargetDoc, RolesDoc, RoutingStore};

const LLM_ROOT: &str = "/mnt/llm";

/// Write a live `/mnt/llm` control command when the tree is mounted.
fn live_ctl(path: &str, command: &str) -> bool {
    let target = std::path::Path::new(path);
    if !target.is_file() {
        return false;
    }
    std::fs::write(target, command.as_bytes()).is_ok()
}

fn live_read(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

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
    let model = profile.settings.get("model").cloned().unwrap_or_default();
    print_quota_summary(account_id, store.read_quotas().get(account_id));
    print_cooldown_summary(account_id, store.read_cooldowns().get(account_id));
    if !model.is_empty() {
        let live = format!("{LLM_ROOT}/accounts/{account_id}/quota");
        if let Some(text) = live_read(&live) {
            println!("live_quota: {}", one_line(&text));
        }
    }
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
    run_connection_add(provider, account, label, None, settings, make_default).await
}

/// Execute `alan account remove <account>`.
pub async fn run_account_remove(account_id: &str) -> Result<()> {
    let account_id = validated_profile_id(account_id)?;
    let (mut stores, mut connections) = load_connections().await?;
    let profile = connections
        .profiles
        .remove(&account_id)
        .ok_or_else(|| anyhow::anyhow!("Unknown account `{account_id}`"))?;
    if connections.default_profile.as_deref() == Some(account_id.as_str()) {
        connections.default_profile = None;
    }
    let credential_id = profile.credential_id.clone();
    let mut removed_credential = false;
    if let Some(credential_id) = credential_id.as_deref() {
        let still_used = connections
            .profiles
            .values()
            .any(|profile| profile.credential_id.as_deref() == Some(credential_id));
        if !still_used {
            connections.credentials.remove(credential_id);
            removed_credential = true;
        }
    }
    super::connection::save_connections(&mut stores, &connections).await?;
    if removed_credential && let Some(credential_id) = credential_id.as_deref() {
        let _ = secret_store(&stores)?.delete(credential_id);
        if let Ok(auth) = alan_auth::AuthStorage::new(stores.managed_auth.clone()) {
            let _ = auth.remove_chatgpt_auth(credential_id);
            let _ = auth.remove_google_auth(credential_id);
        }
    }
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
pub fn run_account_quota(account_id: Option<String>, refresh: bool) -> Result<()> {
    let store = RoutingStore::open()?;
    let quotas = store.read_quotas();
    let ids = selected_ids(account_id, quotas.keys().cloned().collect());
    if refresh {
        for id in &ids {
            let path = format!("{LLM_ROOT}/accounts/{id}/ctl");
            if live_ctl(&path, "refresh-quota\n") {
                println!(
                    "Requested live quota refresh for {}.",
                    display_identifier(id)
                );
            } else {
                println!(
                    "Live quota refresh unavailable for {} ({} not mounted).",
                    display_identifier(id),
                    path
                );
            }
        }
    }
    if ids.is_empty() {
        println!("No quota snapshots recorded.");
        return Ok(());
    }
    for id in ids {
        print_quota_summary(&id, quotas.get(&id));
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
        let offline: Vec<_> = ids
            .iter()
            .filter(|id| !live_ctl(&format!("{LLM_ROOT}/accounts/{id}/ctl"), "clear-cooldown\n"))
            .cloned()
            .collect();
        let bindings = alan_os_host::SystemStorePaths::detect()?.connection_bindings()?;
        let removed = bindings.clear_runtime_cooldowns(&offline)?;
        if let Some(id) = account_id.as_deref() {
            let live = offline.is_empty();
            println!(
                "Cleared cooldown for {} (recorded={}, live={}).",
                display_identifier(id),
                if live {
                    records.contains_key(id)
                } else {
                    !removed.is_empty()
                },
                live
            );
        } else {
            println!(
                "Cleared {} recorded cooldown(s).",
                ids.len() - offline.len() + removed.len()
            );
        }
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
        .and_then(serde_json::Value::as_f64)
        .map(|number| format!("{number:.0}"))
        .unwrap_or_else(|| "unknown".to_string())
}

fn one_line(text: &str) -> String {
    let trimmed = text.trim();
    trimmed.chars().take(200).collect()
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
    if let Some(status) = live_read(&format!("{LLM_ROOT}/pools/{pool_id}/status")) {
        println!("live_status: {}", one_line(&status));
    }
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
    let mut affinity = store.read_affinity();
    affinity.version = 1;
    let entry = affinity.pools.entry(pool_id.to_string()).or_default();
    entry.pin = Some(account.to_string());
    entry.updated_by = Some("alan pool pin".to_string());
    store.write_affinity(&affinity)?;
    let live = live_ctl(
        &format!("{LLM_ROOT}/pools/{pool_id}/ctl"),
        &format!("pin {account}\n"),
    );
    println!(
        "Pinned pool {} to {}{}",
        display_identifier(pool_id),
        display_identifier(account),
        if live {
            " (live applied)"
        } else {
            " (recorded; applies on next live refresh)"
        }
    );
    Ok(())
}

/// Execute `alan pool unpin <pool>`.
pub fn run_pool_unpin(pool_id: &str) -> Result<()> {
    let store = RoutingStore::open()?;
    ensure_pool(&store, pool_id)?;
    let mut affinity = store.read_affinity();
    affinity.version = 1;
    let entry = affinity.pools.entry(pool_id.to_string()).or_default();
    entry.pin = None;
    entry.updated_by = Some("alan pool unpin".to_string());
    store.write_affinity(&affinity)?;
    let live = live_ctl(&format!("{LLM_ROOT}/pools/{pool_id}/ctl"), "unpin\n");
    println!(
        "Unpinned pool {}{}",
        display_identifier(pool_id),
        if live {
            " (live applied)"
        } else {
            " (recorded; applies on next live refresh)"
        }
    );
    Ok(())
}

/// Execute `alan pool clear-affinity <pool>`.
pub fn run_pool_clear_affinity(pool_id: &str) -> Result<()> {
    let store = RoutingStore::open()?;
    ensure_pool(&store, pool_id)?;
    let mut affinity = store.read_affinity();
    affinity.version = 1;
    affinity.pools.remove(pool_id);
    store.write_affinity(&affinity)?;
    let live = live_ctl(
        &format!("{LLM_ROOT}/pools/{pool_id}/ctl"),
        "clear-affinity\n",
    );
    println!(
        "Cleared affinity for pool {}{}",
        display_identifier(pool_id),
        if live {
            " (live applied)"
        } else {
            " (recorded; applies on next live refresh)"
        }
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

/// Execute `alan role list`.
pub fn run_role_list() -> Result<()> {
    let roles = RoutingStore::open()?.read_roles();
    for role in store::ROLES {
        match roles.get(role) {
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
    let target = validate_role_target(&store, target)?;
    let path = store.roles_path();
    let mut roles = store.read_roles();
    roles.version = 1;
    roles.set(
        role,
        Some(RoleTargetDoc {
            target: target.clone(),
        }),
    )?;
    store
        .write_roles(&roles)
        .with_context(|| format!("write {}", path.display()))?;
    println!("Bound role `{role}` -> {target}");
    Ok(())
}

/// Execute `alan role clear <role>`.
pub fn run_role_clear(role: &str) -> Result<()> {
    let store = RoutingStore::open()?;
    let path = store.roles_path();
    let mut roles: RolesDoc = store.read_roles();
    roles.version = 1;
    roles.set(role, None)?;
    store
        .write_roles(&roles)
        .with_context(|| format!("write {}", path.display()))?;
    println!("Cleared role `{role}` (capability withheld)");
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
        return Ok(if model.contains('/') {
            alan_service_manager::RoleTarget::account_call(account, model).target
        } else {
            target.to_string()
        });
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
    let roles = store.read_roles();
    match roles.get(role) {
        Some(target) => println!("{role}: {}", target.target),
        None => println!("{role}: (unbound)"),
    }
    Ok(())
}

#[cfg(test)]
#[path = "account/tests.rs"]
mod tests;
