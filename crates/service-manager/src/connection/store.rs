//! Directory-backed Connection metadata store (ADR-0064 §5).
//!
//! Non-secret Connection metadata lives under `<connections-dir>/`:
//!
//! ```text
//! accounts/<id>.toml    # ConnectionProfile + opaque credential metadata
//! pools/<id>.toml       # pool strategy + candidates + fallback policy
//! roles.toml            # default/system1/system2 role bindings
//! runtime/quotas.json   # sanitized AccountQuotaSnapshot projections
//! runtime/cooldowns.json# sanitized CooldownTable projections
//! ```
//!
//! Legacy `<connections-dir>/connections.toml` migrates in once. Secret bytes
//! (API keys, OAuth tokens) never enter this tree; only opaque `credential_id`
//! references do.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::connection_profile::{ConnectionCredential, ConnectionProfile, ConnectionsFile};

pub(crate) const STORE_VERSION: u32 = 1;
pub(crate) const ACCOUNTS_DIR: &str = "accounts";
pub(crate) const POOLS_DIR: &str = "pools";
pub(crate) const ROLES_FILE: &str = "roles.toml";
pub(crate) const RUNTIME_DIR: &str = "runtime";
pub(crate) const QUOTAS_FILE: &str = "quotas.json";
pub(crate) const COOLDOWNS_FILE: &str = "cooldowns.json";

/// Canonical runtime role names bound onto `/mnt/llm/<role>`.
pub(crate) const ROLE_NAMES: [&str; 3] = ["default", "system1", "system2"];

/// A role target: `accounts/<account>/call/<model>` or `pools/<pool>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleTarget {
    /// llmfs-relative target path (`accounts/<acc>/call/<model>` | `pools/<pool>`).
    pub target: String,
}

impl RoleTarget {
    pub(crate) fn new(target: impl Into<String>) -> Self {
        Self {
            target: target.into(),
        }
    }

    /// The account/connection name a role targets, if it names an account call.
    pub(crate) fn account(&self) -> Option<&str> {
        let rest = self.target.strip_prefix("accounts/")?;
        rest.split_once('/').map(|(account, _)| account)
    }

    /// The pool name a role targets, if it names a pool.
    #[allow(
        dead_code,
        reason = "consumed by the `alan role` CLI role-target inspection"
    )]
    pub(crate) fn pool(&self) -> Option<&str> {
        self.target.strip_prefix("pools/")
    }
}

/// `roles.toml`: named role -> target bind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RolesFile {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<RoleTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system1: Option<RoleTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system2: Option<RoleTarget>,
}

impl Default for RolesFile {
    fn default() -> Self {
        Self {
            version: STORE_VERSION,
            default: None,
            system1: None,
            system2: None,
        }
    }
}

impl RolesFile {
    pub(crate) fn get(&self, role: &str) -> Option<&RoleTarget> {
        match role {
            "default" => self.default.as_ref(),
            "system1" => self.system1.as_ref(),
            "system2" => self.system2.as_ref(),
            _ => None,
        }
    }

    #[allow(
        dead_code,
        reason = "consumed by the `alan role` CLI role-binding setter"
    )]
    pub(crate) fn set(&mut self, role: &str, target: Option<RoleTarget>) -> Result<()> {
        match role {
            "default" => self.default = target,
            "system1" => self.system1 = target,
            "system2" => self.system2 = target,
            other => anyhow::bail!("unknown runtime role `{other}`"),
        }
        Ok(())
    }
}

/// One `accounts/<id>.toml` document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AccountFile {
    pub version: u32,
    pub id: String,
    pub profile: ConnectionProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<ConnectionCredential>,
}

/// One `pools/<id>.toml` document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PoolFile {
    pub version: u32,
    pub id: String,
    pub strategy: String,
    #[serde(default)]
    pub candidates: Vec<PoolCandidate>,
    #[serde(default)]
    pub cross_model_fallback: bool,
}

/// A pool candidate `(account, model)` pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PoolCandidate {
    pub account: String,
    pub model: String,
}

/// One persisted cooldown record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CooldownRecord {
    pub kind: String,
    pub until_unix: i64,
    pub reason: String,
}

/// Sanitized runtime quota projection keyed by account.
pub(crate) type QuotaRecords = BTreeMap<String, serde_json::Value>;
/// Sanitized runtime cooldown projection keyed by account.
pub(crate) type CooldownRecords = BTreeMap<String, CooldownRecord>;

/// Directory-backed Connection metadata store rooted at the connections dir.
#[derive(Clone)]
pub(crate) struct ConnectionStore {
    root: PathBuf,
}

impl ConnectionStore {
    /// Derive the store root from the legacy metadata path's parent directory.
    pub(crate) fn root_for(metadata_path: &Path) -> Result<Self> {
        let root = metadata_path
            .parent()
            .context("connection metadata path has no parent")?
            .to_path_buf();
        Ok(Self { root })
    }

    #[allow(
        dead_code,
        reason = "consumed by the `alan pool` CLI store-root inspection"
    )]
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    fn accounts_dir(&self) -> PathBuf {
        self.root.join(ACCOUNTS_DIR)
    }

    fn pools_dir(&self) -> PathBuf {
        self.root.join(POOLS_DIR)
    }

    pub(crate) fn roles_path(&self) -> PathBuf {
        self.root.join(ROLES_FILE)
    }

    fn runtime_dir(&self) -> PathBuf {
        self.root.join(RUNTIME_DIR)
    }

    pub(crate) fn quotas_path(&self) -> PathBuf {
        self.runtime_dir().join(QUOTAS_FILE)
    }

    pub(crate) fn cooldowns_path(&self) -> PathBuf {
        self.runtime_dir().join(COOLDOWNS_FILE)
    }

    /// Whether the directory store has been initialized (roles.toml present).
    pub(crate) fn is_initialized(&self) -> bool {
        self.roles_path().is_file()
    }

    /// One-shot migration from the legacy `connections.toml` aggregate.
    ///
    /// Returns `true` when a migration ran. The directory store is validated by
    /// re-reading it before the legacy file is left in place as a mirror.
    pub(crate) fn migrate_from_legacy(&self, legacy: &ConnectionsFile) -> Result<bool> {
        if self.is_initialized() {
            return Ok(false);
        }
        self.write_accounts(legacy)?;
        let roles = default_roles(legacy);
        self.write_roles(&roles)?;
        // Validate: accounts and roles round-trip cleanly before success.
        self.read_account_ids()
            .context("validate migrated accounts")?;
        self.read_roles().context("validate migrated roles")?;
        Ok(true)
    }

    /// Write one `accounts/<id>.toml` per profile plus its opaque credential.
    pub(crate) fn write_accounts(&self, connections: &ConnectionsFile) -> Result<()> {
        let dir = self.accounts_dir();
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("create accounts dir {}", dir.display()))?;
        for (id, profile) in &connections.profiles {
            let credential = profile
                .credential_id
                .as_ref()
                .and_then(|credential| connections.credentials.get(credential))
                .cloned();
            let account = AccountFile {
                version: STORE_VERSION,
                id: id.clone(),
                profile: profile.clone(),
                credential,
            };
            write_toml(&dir.join(format!("{id}.toml")), &account)?;
        }
        // Remove accounts whose profiles disappeared.
        let keep: std::collections::BTreeSet<&str> =
            connections.profiles.keys().map(String::as_str).collect();
        remove_stale(&dir, &keep)?;
        Ok(())
    }

    /// Read the account ids currently present in the store.
    pub(crate) fn read_account_ids(&self) -> Result<Vec<String>> {
        let dir = self.accounts_dir();
        let mut ids = Vec::new();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Ok(ids);
        };
        for entry in entries {
            let path = entry?.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("toml")
                && let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
            {
                ids.push(stem.to_string());
            }
        }
        ids.sort();
        Ok(ids)
    }

    /// Write `pools/<id>.toml` documents.
    #[allow(dead_code, reason = "consumed by the `alan pool` CLI authoring path")]
    pub(crate) fn write_pools(&self, pools: &BTreeMap<String, PoolFile>) -> Result<()> {
        let dir = self.pools_dir();
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("create pools dir {}", dir.display()))?;
        for (id, pool) in pools {
            write_toml(&dir.join(format!("{id}.toml")), pool)?;
        }
        let keep: std::collections::BTreeSet<&str> = pools.keys().map(String::as_str).collect();
        remove_stale(&dir, &keep)?;
        Ok(())
    }

    /// Read all pool documents.
    pub(crate) fn read_pools(&self) -> Result<BTreeMap<String, PoolFile>> {
        let dir = self.pools_dir();
        let mut pools = BTreeMap::new();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Ok(pools);
        };
        for entry in entries {
            let path = entry?.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("toml") {
                continue;
            }
            let content = std::fs::read_to_string(&path)
                .with_context(|| format!("read pool {}", path.display()))?;
            let pool: PoolFile = toml::from_str(&content)
                .with_context(|| format!("parse pool {}", path.display()))?;
            pools.insert(pool.id.clone(), pool);
        }
        Ok(pools)
    }

    pub(crate) fn write_roles(&self, roles: &RolesFile) -> Result<()> {
        write_toml(&self.roles_path(), roles)
    }

    pub(crate) fn read_roles(&self) -> Result<RolesFile> {
        let content = std::fs::read_to_string(self.roles_path())
            .with_context(|| format!("read roles {}", self.roles_path().display()))?;
        toml::from_str(&content).context("parse roles.toml")
    }

    /// Load roles, defaulting to an empty set when the store is absent.
    pub(crate) fn load_roles(&self) -> RolesFile {
        if self.is_initialized() {
            self.read_roles().unwrap_or_default()
        } else {
            RolesFile::default()
        }
    }

    pub(crate) fn write_quotas(&self, quotas: &QuotaRecords) -> Result<()> {
        std::fs::create_dir_all(self.runtime_dir())
            .with_context(|| format!("create runtime dir {}", self.runtime_dir().display()))?;
        write_json(&self.quotas_path(), quotas)
    }

    pub(crate) fn read_quotas(&self) -> QuotaRecords {
        read_json(&self.quotas_path()).unwrap_or_default()
    }

    pub(crate) fn write_cooldowns(&self, cooldowns: &CooldownRecords) -> Result<()> {
        std::fs::create_dir_all(self.runtime_dir())
            .with_context(|| format!("create runtime dir {}", self.runtime_dir().display()))?;
        write_json(&self.cooldowns_path(), cooldowns)
    }

    pub(crate) fn read_cooldowns(&self) -> CooldownRecords {
        read_json(&self.cooldowns_path()).unwrap_or_default()
    }

    /// Reconstruct the legacy `ConnectionsFile` aggregate from the directory store.
    ///
    /// Used when the legacy `connections.toml` mirror is absent but the directory
    /// store is initialized (the directory store is the durable owner).
    pub(crate) fn load_aggregate(&self) -> Result<ConnectionsFile> {
        let mut aggregate = ConnectionsFile::default();
        let dir = self.accounts_dir();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Ok(aggregate);
        };
        let mut paths = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("toml") {
                paths.push(path);
            }
        }
        paths.sort();
        for path in paths {
            let content = std::fs::read_to_string(&path)
                .with_context(|| format!("read account {}", path.display()))?;
            let account: AccountFile = toml::from_str(&content)
                .with_context(|| format!("parse account {}", path.display()))?;
            if let Some(credential) = account.credential.clone()
                && let Some(credential_id) = account.profile.credential_id.clone()
            {
                aggregate.credentials.insert(credential_id, credential);
            }
            aggregate.profiles.insert(account.id, account.profile);
        }
        let roles = self.load_roles();
        aggregate.default_profile = roles
            .default
            .as_ref()
            .and_then(RoleTarget::account)
            .filter(|account| aggregate.profiles.contains_key(*account))
            .map(str::to_string);
        Ok(aggregate)
    }

    /// Keep `roles.toml`'s `default` bind in sync with the aggregate default.
    ///
    /// Explicit `system1`/`system2` binds are preserved; only `default` is derived.
    pub(crate) fn sync_roles_default(&self, connections: &ConnectionsFile) -> Result<()> {
        let mut roles = if self.is_initialized() {
            self.read_roles()?
        } else {
            RolesFile::default()
        };
        roles.default = connections
            .default_profile
            .as_deref()
            .and_then(|profile_id| connections.profiles.get(profile_id))
            .map(|profile| {
                let model = profile.settings.get("model").cloned().unwrap_or_default();
                RoleTarget::new(format!(
                    "accounts/{}/call/{model}",
                    connections.default_profile.as_deref().unwrap_or_default()
                ))
            });
        self.write_roles(&roles)
    }
}

/// Derive `roles.toml` bindings from a migrated aggregate.
///
/// `default` points at the default profile's call path; `system1`/`system2` stay
/// unbound so capability is withheld until an operator binds them.
pub(crate) fn default_roles(connections: &ConnectionsFile) -> RolesFile {
    let mut roles = RolesFile::default();
    if let Some(profile_id) = connections.default_profile.as_deref()
        && let Some(profile) = connections.profiles.get(profile_id)
    {
        let model = profile.settings.get("model").cloned().unwrap_or_default();
        roles.default = Some(RoleTarget::new(format!(
            "accounts/{profile_id}/call/{model}"
        )));
    }
    roles
}

fn write_toml<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let rendered = toml::to_string_pretty(value).context("encode toml")?;
    write_atomic(path, rendered.as_bytes())
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let rendered = serde_json::to_string_pretty(value).context("encode json")?;
    write_atomic(path, rendered.as_bytes())
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let content =
        std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_str(&content).with_context(|| format!("parse {}", path.display()))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .context("store file has no parent directory")?;
    std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    staged
        .persist(path)
        .with_context(|| format!("replace {}", path.display()))?;
    Ok(())
}

fn remove_stale(dir: &Path, keep: &std::collections::BTreeSet<&str>) -> Result<()> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("toml") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if !keep.contains(stem) {
            let _ = std::fs::remove_file(&path);
        }
    }
    Ok(())
}
