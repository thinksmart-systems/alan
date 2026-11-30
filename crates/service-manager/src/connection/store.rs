//! Directory-backed Connection metadata store (ADR-0065 §5).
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
//! Legacy `connections.toml` migrates in once. Secret bytes
//! (API keys, OAuth tokens) never enter this tree; only opaque `credential_id`
//! references do.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::connection_profile::{ConnectionCredential, ConnectionProfile, ConnectionsFile};

pub(crate) const STORE_VERSION: u32 = 1;
const MIGRATION_COMPLETE: &str = ".migration-complete";
const UNBOUND_CREDENTIALS: &str = "credentials.toml";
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

    /// Construct an account bind from its raw provider model slug.
    pub fn account_call(account: &str, model: &str) -> Self {
        Self::new(format!(
            "accounts/{account}/call/{}",
            alan_llmfs::encode_model_id(model)
        ))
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

/// Read-only view of the current Connection metadata sources.
pub struct ConnectionStoreInspection {
    directory: ConnectionStore,
    legacy: PathBuf,
    directory_metadata: bool,
}

impl ConnectionStoreInspection {
    pub(crate) fn open(metadata_path: &Path) -> Result<Self> {
        let store = ConnectionStore::root_for(metadata_path)?;
        if store.is_initialized() {
            return Ok(Self {
                directory: store,
                legacy: metadata_path.to_path_buf(),
                directory_metadata: true,
            });
        }
        let (existing, legacy) = store.pre_migration_sources(metadata_path)?;
        let directory_metadata = existing.accounts_dir().exists()
            || (!legacy.is_file() && existing.roles_path().is_file());
        let directory = if directory_metadata
            || existing.roles_path().exists()
            || existing.pools_dir().exists()
            || existing.runtime_dir().exists()
        {
            existing
        } else {
            store
        };
        Ok(Self {
            directory,
            legacy,
            directory_metadata,
        })
    }

    /// Directory containing routing diagnostics for the selected layout.
    pub fn directory(&self) -> &Path {
        self.directory.root()
    }

    /// Path supplying the account/profile metadata.
    pub fn metadata_path(&self) -> &Path {
        if self.directory_metadata {
            self.directory()
        } else {
            &self.legacy
        }
    }

    /// Read profile metadata without initializing the store or taking a write lock.
    pub fn read_metadata(&self) -> Result<Option<ConnectionsFile>> {
        if self.directory_metadata {
            return self.directory.load_aggregate().map(Some);
        }
        let mut connections = ConnectionsFile::read_legacy(&self.legacy)?;
        if let Some(connections) = connections.as_mut()
            && self.directory.roles_path().exists()
        {
            apply_default_role(connections, &self.directory.read_roles()?);
        }
        Ok(connections)
    }
}

impl ConnectionStore {
    /// Derive the store root from the legacy metadata path's parent directory.
    pub(crate) fn root_for(metadata_path: &Path) -> Result<Self> {
        let parent = metadata_path
            .parent()
            .context("connection metadata path has no parent")?;
        let system = if parent.ends_with("services/connections") {
            parent
                .parent()
                .and_then(Path::parent)
                .context("legacy Connection Store has no system root")?
        } else {
            parent
        };
        Ok(Self {
            root: system.join("connections"),
        })
    }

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

    pub(crate) fn is_initialized(&self) -> bool {
        self.root.join(MIGRATION_COMPLETE).is_file()
    }

    fn pre_migration_sources(&self, metadata_path: &Path) -> Result<(Self, PathBuf)> {
        let directory = if self.root.exists() {
            self.clone()
        } else {
            Self {
                root: metadata_path
                    .parent()
                    .context("legacy Connection Store has no parent")?
                    .to_path_buf(),
            }
        };
        let system_legacy = self.root.with_extension("toml");
        let legacy = if system_legacy.is_file() {
            system_legacy
        } else {
            metadata_path.to_path_buf()
        };
        Ok((directory, legacy))
    }

    /// Import the former store or a legacy aggregate under the metadata lock.
    pub(crate) fn initialize(&self, metadata_path: &Path) -> Result<()> {
        let _lock = crate::connection_profile::lock_metadata(metadata_path)?;
        if self.is_initialized() {
            return Ok(());
        }
        let system = self
            .root
            .parent()
            .context("Connection Store has no system root")?;
        let (existing, source) = self.pre_migration_sources(metadata_path)?;
        let staged = tempfile::tempdir_in(system)?;
        let stage = Self {
            root: staged.path().to_path_buf(),
        };
        let existing_accounts = existing.accounts_dir().exists();
        let mut connections = if existing_accounts {
            Some(existing.load_aggregate()?)
        } else {
            ConnectionsFile::read_legacy(&source)?
        };
        if let Some(connections) = connections.as_mut() {
            // Old metadata could embed credentials before endpoint validation was enforced.
            for profile in connections.profiles.values_mut() {
                if let Some(url) = profile.settings.get_mut("base_url")
                    && alan_llmfs::validate_base_url(url).is_err()
                    && let Some(clean) = alan_llmfs::sanitized_base_url(url)
                {
                    *url = clean;
                }
            }
            stage.write_accounts(connections)?;
        }
        let roles = if existing.roles_path().is_file() {
            existing.read_roles()?
        } else {
            connections.as_ref().map(default_roles).unwrap_or_default()
        };
        stage.write_roles(&roles)?;
        if existing.pools_dir().exists() {
            stage.write_pools(&existing.read_pools()?)?;
        }
        stage_runtime_file::<QuotaRecords>(&existing.quotas_path(), &stage.quotas_path())?;
        stage_runtime_file::<CooldownRecords>(&existing.cooldowns_path(), &stage.cooldowns_path())?;
        stage
            .load_aggregate()
            .context("verify staged Connection accounts and roles")?;
        stage
            .read_pools()
            .context("verify staged Connection pools")?;
        if self.root.exists() {
            // Keep files already authored in the canonical store.
            if !existing_accounts && stage.accounts_dir().exists() {
                std::fs::rename(stage.accounts_dir(), self.accounts_dir())?;
                std::fs::rename(
                    stage.root.join(UNBOUND_CREDENTIALS),
                    self.root.join(UNBOUND_CREDENTIALS),
                )?;
            }
            if !self.roles_path().exists() {
                self.write_roles(&roles)?;
            }
            self.load_aggregate()?;
            self.read_pools()?;
            write_atomic(&self.root.join(MIGRATION_COMPLETE), b"verified\n")?;
        } else {
            write_atomic(&stage.root.join(MIGRATION_COMPLETE), b"verified\n")?;
            std::fs::File::open(&stage.root)?.sync_all()?;
            std::fs::rename(&stage.root, &self.root)
                .context("publish verified Connection Store")?;
        }
        std::fs::File::open(system)?.sync_all()?;
        if source.is_file() {
            let retired = source.with_extension("toml.migrated");
            if !retired.exists() {
                std::fs::rename(&source, retired).context("retire legacy Connection metadata")?;
                if let Some(parent) = source.parent() {
                    std::fs::File::open(parent)?.sync_all()?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn save_aggregate(
        &self,
        connections: &ConnectionsFile,
        previous: &ConnectionsFile,
        set_default: bool,
    ) -> Result<()> {
        let mut roles = self.read_roles()?;
        self.write_accounts(connections)?;
        let previous_default = default_roles(previous).default;
        let next_default = default_roles(connections).default;
        if set_default || (roles.default == previous_default && previous_default != next_default) {
            roles.default = next_default;
            self.write_roles(&roles)?;
        }
        Ok(())
    }

    /// Write one `accounts/<id>.toml` per profile plus its opaque credential.
    pub(crate) fn write_accounts(&self, connections: &ConnectionsFile) -> Result<()> {
        validate_keys(connections)?;
        for profile in connections.profiles.values() {
            if let Some(url) = profile.settings.get("base_url") {
                alan_llmfs::validate_base_url(url)?;
            }
        }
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
        let unbound = connections
            .credentials
            .iter()
            .filter(|(id, _)| {
                !connections
                    .profiles
                    .values()
                    .any(|profile| profile.credential_id.as_ref() == Some(*id))
            })
            .map(|(id, credential)| (id.clone(), credential.clone()))
            .collect::<BTreeMap<_, _>>();
        write_toml(&self.root.join(UNBOUND_CREDENTIALS), &unbound)?;

        // Remove accounts whose profiles disappeared.
        let keep: std::collections::BTreeSet<&str> =
            connections.profiles.keys().map(String::as_str).collect();
        remove_stale(&dir, &keep)?;
        Ok(())
    }

    /// Write `pools/<id>.toml` documents.
    #[allow(dead_code, reason = "consumed by the `alan pool` CLI authoring path")]
    pub(crate) fn write_pools(&self, pools: &BTreeMap<String, PoolFile>) -> Result<()> {
        for (id, pool) in pools {
            validate_pool(id, pool)?;
        }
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
        let Some(entries) = read_dir(&dir)? else {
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
            let stem = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .context("invalid pool filename")?;
            validate_pool(stem, &pool)?;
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
        let roles: RolesFile = toml::from_str(&content).context("parse roles.toml")?;
        anyhow::ensure!(roles.version == STORE_VERSION, "unsupported roles version");
        Ok(roles)
    }

    /// Load roles, defaulting to an empty set when the store is absent.
    pub(crate) fn load_roles(&self) -> RolesFile {
        self.read_roles().unwrap_or_default()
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

    /// Reconstruct the profile API's aggregate from the authoritative directory.
    pub(crate) fn load_aggregate(&self) -> Result<ConnectionsFile> {
        let mut aggregate = ConnectionsFile::default();
        let dir = self.accounts_dir();
        if let Some(content) = read_optional(&self.root.join(UNBOUND_CREDENTIALS))? {
            aggregate.credentials =
                toml::from_str(&content).context("parse unbound credentials")?;
        }
        let mut paths = Vec::new();
        for entry in read_dir(&dir)?.into_iter().flatten() {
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
            anyhow::ensure!(
                account.version == STORE_VERSION
                    && path.file_stem().and_then(|stem| stem.to_str()) == Some(&account.id),
                "invalid account id or version"
            );
            if let Some(credential) = account.credential
                && let Some(credential_id) = account.profile.credential_id.clone()
                && let Some(previous) = aggregate
                    .credentials
                    .insert(credential_id, credential.clone())
            {
                anyhow::ensure!(previous == credential, "conflicting credential metadata");
            }
            aggregate.profiles.insert(account.id, account.profile);
        }
        validate_keys(&aggregate)?;
        let roles = if self.roles_path().exists() {
            self.read_roles()?
        } else {
            RolesFile::default()
        };
        apply_default_role(&mut aggregate, &roles);
        Ok(aggregate)
    }
}

fn apply_default_role(aggregate: &mut ConnectionsFile, roles: &RolesFile) {
    aggregate.default_profile = roles
        .default
        .as_ref()
        .and_then(RoleTarget::account)
        .filter(|account| aggregate.profiles.contains_key(*account))
        .map(str::to_string);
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
        let settings = crate::connection_profile::normalize_profile_settings(
            profile.provider,
            &profile.settings,
        );
        let model = settings
            .get("model")
            .map(String::as_str)
            .unwrap_or_default();
        roles.default = Some(RoleTarget::account_call(profile_id, model));
    }
    roles
}

fn stage_runtime_file<T>(source: &Path, target: &Path) -> Result<()>
where
    T: Serialize + for<'de> Deserialize<'de> + PartialEq,
{
    if let Some(content) = read_optional(source)? {
        let value: T = serde_json::from_str(&content)
            .with_context(|| format!("parse {}", source.display()))?;
        write_json(target, &value)?;
        anyhow::ensure!(
            read_json::<T>(target)? == value,
            "runtime Connection metadata did not round trip"
        );
    }
    Ok(())
}

fn write_toml<T: Serialize + for<'de> Deserialize<'de> + PartialEq>(
    path: &Path,
    value: &T,
) -> Result<()> {
    let rendered = toml::to_string_pretty(value).context("encode toml")?;
    anyhow::ensure!(
        &toml::from_str::<T>(&rendered)? == value,
        "Connection metadata did not round trip"
    );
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
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

fn remove_stale(dir: &Path, keep: &std::collections::BTreeSet<&str>) -> Result<()> {
    let Some(entries) = read_dir(dir)? else {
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
            std::fs::remove_file(&path).context("remove retired Connection metadata")?;
        }
    }
    Ok(())
}

pub(crate) fn validate_keys(connections: &ConnectionsFile) -> Result<()> {
    for id in connections
        .profiles
        .keys()
        .chain(connections.credentials.keys())
        .chain(
            connections
                .profiles
                .values()
                .filter_map(|profile| profile.credential_id.as_ref()),
        )
    {
        super::validate_id(id)?;
    }
    Ok(())
}

fn validate_pool(id: &str, pool: &PoolFile) -> Result<()> {
    super::validate_id(id)?;
    anyhow::ensure!(
        pool.id == id && pool.version == STORE_VERSION,
        "invalid pool id or version"
    );
    anyhow::ensure!(
        alan_llmfs::PoolStrategy::from_name(&pool.strategy).is_some(),
        "invalid pool strategy"
    );
    for candidate in &pool.candidates {
        super::validate_id(&candidate.account)?;
    }
    Ok(())
}

fn read_optional(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}

fn read_dir(path: &Path) -> Result<Option<std::fs::ReadDir>> {
    match std::fs::read_dir(path) {
        Ok(entries) => Ok(Some(entries)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}
