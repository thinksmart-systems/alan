//! Directory-backed routing store access for `alan account|pool|role` (ADR-0065).
//!
//! Reads and writes `<connections-dir>/{accounts,pools,roles.toml,runtime}` without
//! exposing secret bytes. Opaque `credential_id` references only.

use alan_service_manager::{
    AffinityDoc, ConnectionCredential, ConnectionProfile, ConnectionStoreBindings, RoleTarget,
    RolesFile,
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

/// One `pools/<id>.toml` document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct PoolDoc {
    pub version: u32,
    pub id: String,
    pub strategy: String,
    #[serde(default)]
    pub candidates: Vec<PoolCandidateDoc>,
    #[serde(default)]
    pub cross_model_fallback: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct PoolCandidateDoc {
    pub account: String,
    pub model: String,
}

/// Sanitized runtime cooldown projection (`runtime/cooldowns.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct CooldownRecord {
    pub kind: String,
    pub until_unix: i64,
    pub reason: String,
}

pub(super) type QuotaRecords = BTreeMap<String, serde_json::Value>;
pub(super) type CooldownRecords = BTreeMap<String, CooldownRecord>;

/// Directory-backed store rooted at the Connection Service connections dir.
#[derive(Debug, Clone)]
pub(super) struct RoutingStore {
    pub(super) root: PathBuf,
    pub(super) bindings: ConnectionStoreBindings,
}

impl RoutingStore {
    /// Resolve the explicit product Connection Store directory.
    pub(super) fn open() -> Result<Self> {
        let bindings = alan_os_host::SystemStorePaths::detect()?.connection_bindings()?;
        alan_service_manager::ConnectionService::open(&bindings)?;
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

    pub(super) fn read_pools(&self) -> Result<Vec<PoolDoc>> {
        let mut pools = read_dir_toml::<PoolDoc>(&self.pools_dir())?;
        pools.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(pools)
    }

    pub(super) fn read_pool(&self, id: &str) -> Result<Option<PoolDoc>> {
        validate_key(id)?;
        read_toml_opt(&self.pools_dir().join(format!("{id}.toml")))
    }

    pub(super) fn read_roles(&self) -> Result<RolesFile> {
        self.bindings.read_roles()
    }

    pub(super) fn set_role(&self, name: &str, target: Option<RoleTarget>) -> Result<()> {
        self.bindings.set_role(name, target)
    }

    pub(super) fn read_affinity(&self) -> AffinityDoc {
        read_json_opt(&self.affinity_path())
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub(super) fn edit_affinity(&self, edit: impl FnOnce(&mut AffinityDoc)) -> Result<()> {
        self.bindings.edit_affinity(edit)
    }

    pub(super) fn read_quotas(&self) -> QuotaRecords {
        read_json_opt(&self.quotas_path())
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub(super) fn read_cooldowns(&self) -> CooldownRecords {
        read_json_opt(&self.cooldowns_path())
            .ok()
            .flatten()
            .unwrap_or_default()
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
