//! Directory-backed routing store access for `alan account|pool|role` (ADR-0065).
//!
//! Reads and writes `<connections-dir>/{accounts,pools,roles.toml,runtime}` without
//! exposing secret bytes. Opaque `credential_id` references only.

pub(crate) use alan_service_manager::CooldownRecord;
use alan_service_manager::{
    AffinityDoc, ConnectionCredential, ConnectionProfile, ConnectionStoreBindings, PoolFile,
    RoleTarget, RolesFile,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(super) const ROLES: [&str; 3] = ["default", "system1", "system2"];

/// One `accounts/<id>.toml` document (mirrors the Connection Service owner).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct AccountDoc {
    pub version: u32,
    pub id: String,
    pub profile: ConnectionProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<ConnectionCredential>,
}

pub(crate) type QuotaRecords = BTreeMap<String, serde_json::Value>;
pub(crate) type CooldownRecords = BTreeMap<String, CooldownRecord>;

/// Directory-backed store rooted at the Connection Service connections dir.
#[derive(Debug, Clone)]
pub(crate) struct RoutingStore {
    pub(super) root: PathBuf,
    pub(crate) bindings: ConnectionStoreBindings,
}

impl RoutingStore {
    /// Resolve the explicit product Connection Store directory.
    pub(crate) fn open() -> Result<Self> {
        let bindings = alan_os_host::SystemStorePaths::detect()?.connection_bindings()?;
        alan_service_manager::ConnectionService::open(&bindings)?;
        Self::from_bindings(bindings)
    }

    pub(crate) fn from_bindings(bindings: ConnectionStoreBindings) -> Result<Self> {
        let root = bindings.directory()?;
        Ok(Self { root, bindings })
    }

    #[cfg(test)]
    pub(super) fn at(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let bindings =
            ConnectionStoreBindings::new(root.parent().unwrap().join("connections.toml")).unwrap();
        Self { root, bindings }
    }

    pub(super) fn accounts_dir(&self) -> PathBuf {
        self.root.join("accounts")
    }

    pub(super) fn pools_dir(&self) -> PathBuf {
        self.root.join("pools")
    }

    pub(super) fn affinity_path(&self) -> PathBuf {
        self.root.join("runtime").join("affinity.json")
    }

    pub(super) fn cooldowns_path(&self) -> PathBuf {
        self.root.join("runtime").join("cooldowns.json")
    }

    pub(super) fn quotas_path(&self) -> PathBuf {
        self.root.join("runtime").join("quotas.json")
    }

    pub(super) fn read_account(&self, id: &str) -> Result<Option<AccountDoc>> {
        validate_key(id)?;
        read_toml_opt(&self.accounts_dir().join(format!("{id}.toml")))
    }

    #[cfg(test)]
    pub(super) fn read_accounts(&self) -> Result<Vec<AccountDoc>> {
        read_dir_toml::<AccountDoc>(&self.accounts_dir())
    }

    pub(crate) fn read_pools(&self) -> Result<Vec<PoolFile>> {
        let mut pools = read_dir_toml::<PoolFile>(&self.pools_dir())?;
        pools.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(pools)
    }

    pub(crate) fn read_pool(&self, id: &str) -> Result<Option<PoolFile>> {
        validate_key(id)?;
        read_toml_opt(&self.pools_dir().join(format!("{id}.toml")))
    }

    pub(crate) fn read_roles(&self) -> Result<RolesFile> {
        self.bindings.read_roles()
    }

    pub(super) fn set_role(&self, name: &str, target: Option<RoleTarget>) -> Result<()> {
        self.bindings.set_role(name, target)
    }

    pub(crate) fn read_affinity(&self) -> AffinityDoc {
        read_json_opt(&self.affinity_path())
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub(super) fn edit_affinity(&self, edit: impl FnOnce(&mut AffinityDoc)) -> Result<()> {
        self.bindings.edit_affinity(edit)
    }

    pub(crate) fn read_quotas(&self) -> QuotaRecords {
        read_json_opt(&self.quotas_path())
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub(crate) fn read_usage_ledger(&self) -> alan_service_manager::UsageLedgerDoc {
        self.bindings.read_usage_ledger().unwrap_or_default()
    }

    pub(crate) fn read_cooldowns(&self) -> CooldownRecords {
        read_json_opt(&self.cooldowns_path())
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    #[allow(dead_code, reason = "called from foreground binary module")]
    pub(crate) async fn refresh_quotas(
        &self,
        account: Option<&str>,
        host: &alan_os_host::HostStorePaths,
    ) -> Result<()> {
        self.refresh_quotas_with_stale(account, 0, host).await
    }

    pub(crate) async fn refresh_quotas_with_stale(
        &self,
        account: Option<&str>,
        stale_secs: u64,
        host: &alan_os_host::HostStorePaths,
    ) -> Result<()> {
        let secrets = alan_os_host::SecretStore::from_directory(&host.credentials)?;
        alan_service_manager::probe_and_persist_stale_account_quotas(
            &self.bindings,
            account,
            stale_secs,
            Some(&host.managed_auth),
            |id| secrets.load(id),
        )
        .await
    }

    pub(crate) fn create_pool(&self, pool: PoolFile) -> Result<()> {
        self.validate_pool_candidates(&pool)?;
        self.bindings.create_pool(pool)
    }

    #[allow(dead_code, reason = "called from foreground binary module")]
    pub(crate) fn update_pool(&self, pool: PoolFile) -> Result<()> {
        self.require_pool(&pool.id)?;
        self.save_pool(pool)
    }

    pub(super) fn save_pool(&self, pool: PoolFile) -> Result<()> {
        self.validate_pool_candidates(&pool)?;
        self.bindings.upsert_pool(pool)
    }

    fn validate_pool_candidates(&self, pool: &PoolFile) -> Result<()> {
        for candidate in &pool.candidates {
            anyhow::ensure!(
                self.read_account(&candidate.account)?.is_some(),
                "Unknown account `{}` for pool candidate",
                candidate.account
            );
        }
        Ok(())
    }

    pub(super) fn require_pool(&self, id: &str) -> Result<PoolFile> {
        self.read_pool(id)?
            .with_context(|| format!("Unknown routing pool `{id}`"))
    }

    pub(crate) fn remove_pool(&self, id: &str) -> Result<()> {
        anyhow::ensure!(
            self.bindings.remove_pool(id)?,
            "Unknown routing pool `{id}`"
        );
        if self.read_affinity().pools.contains_key(id) {
            self.forget_pool_affinity(id).with_context(|| {
                format!("Removed pool `{id}`, but could not clear its affinity")
            })?;
        }
        Ok(())
    }

    pub(crate) fn set_pool_pin(
        &self,
        id: &str,
        account: Option<&str>,
        updated_by: &str,
    ) -> Result<()> {
        let pool = self.require_pool(id)?;
        if let Some(account) = account {
            anyhow::ensure!(
                pool.candidates
                    .iter()
                    .any(|candidate| candidate.account == account),
                "Account `{account}` is not a candidate of pool `{id}`"
            );
        }
        self.edit_affinity(|affinity| {
            let entry = affinity.pools.entry(id.to_string()).or_default();
            entry.pin = account.map(ToOwned::to_owned);
            entry.updated_by = Some(updated_by.to_string());
        })
    }

    pub(crate) fn clear_pool_affinity(&self, id: &str) -> Result<()> {
        self.require_pool(id)?;
        self.forget_pool_affinity(id)
    }

    fn forget_pool_affinity(&self, id: &str) -> Result<()> {
        self.edit_affinity(|affinity| {
            affinity.pools.remove(id);
        })
    }

    #[cfg(test)]
    pub(super) fn write_cooldowns(&self, records: &CooldownRecords) -> Result<()> {
        write_json(&self.cooldowns_path(), records)
    }
}

pub(super) fn read_toml_opt<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let value = toml::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
    Ok(Some(value))
}

fn read_dir_toml<T: for<'de> Deserialize<'de>>(dir: &Path) -> Result<Vec<T>> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("toml") {
            paths.push(path);
        }
    }
    paths.sort();
    let mut values = Vec::with_capacity(paths.len());
    for path in paths {
        let text =
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        if let Ok(value) = toml::from_str::<T>(&text) {
            values.push(value);
        }
    }
    Ok(values)
}

fn read_json_opt<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    Ok(Some(
        serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))?,
    ))
}

#[cfg(test)]
fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let rendered = serde_json::to_string_pretty(value).context("encode json")?;
    write_file(path, rendered.as_bytes())
}

#[cfg(test)]
fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    std::fs::write(path, bytes).with_context(|| format!("write {}", path.display()))
}

fn validate_key(id: &str) -> Result<()> {
    anyhow::ensure!(
        alan_service_manager::sanitize_identifier(id).as_deref() == Some(id),
        "invalid Connection Store identifier"
    );
    Ok(())
}
