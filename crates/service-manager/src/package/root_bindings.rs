//! Durable System Store Root package bindings unified onto three states:
//! `Catalog` (zero authority), `Manuals` (read-only `/man` attached), and
//! `Active` (explicit runtime grants), with deterministic one-way migration
//! of legacy `schema_version = 1` `root-bindings.json` records.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use super::events::PackageEventKind;
use super::fs_safety::{ensure_owned_directory, ensure_owned_file};
use super::grant_dir_guard::validate_fileserver_grant_dir;
use super::{
    PackageCatalog, PackageKind, PackageRecord, PackageService, PackageState, validate_package_id,
};

const ROOT_BINDINGS_FILE: &str = "root-bindings.json";
const ROOT_BINDINGS_SCHEMA_VERSION: u16 = 2;
const LEGACY_ROOT_BINDINGS_SCHEMA_VERSION: u16 = 1;
const MAX_ROOT_BINDINGS_BYTES: u64 = 1024 * 1024;

/// Unified three-state Root projection level for an installed Quartermaster package.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootBindingMode {
    /// Stored and verified in Package Store; zero authority, nothing projected.
    #[default]
    Catalog,
    /// Read-only `/man/<pkg>` (and `/lib/pkg/<pkg>`) projected and indexed; zero runtime execution.
    Manuals,
    /// Explicit runtime activation with least-privilege grants (`access`, `allow_network`, `host_grant_ids`).
    Active,
}

impl RootBindingMode {
    /// Stable lowercase wire label used in CLI output and JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Manuals => "manuals",
            Self::Active => "active",
        }
    }
}

/// Mount access mode granted when activating a service-providing package (`ap` or `mcp`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileserverMountAccess {
    /// Discovery and read-only operations only (rejects `call` / mutating writes fail-closed).
    #[default]
    ReadOnly,
    /// Permits mutating writes / `call` writes gated by Alan's policy and HITE Yield.
    ReadWrite,
}

impl FileserverMountAccess {
    /// Stable lowercase label used in CLI flags and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ReadWrite => "read_write",
        }
    }

    /// Short wire/CLI access token (`"ro"` or `"rw"`).
    pub const fn as_short_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "ro",
            Self::ReadWrite => "rw",
        }
    }

    /// Convert to Kernel mount access policy.
    pub const fn into_kernel_access(self) -> alan_kernel::Access {
        match self {
            Self::ReadOnly => alan_kernel::Access::ReadOnly,
            Self::ReadWrite => alan_kernel::Access::ReadWrite,
        }
    }
}

/// Explicit user-approved host directory grant scoped to one confined `fileserver`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileserverGrantDir {
    /// Canonical host directory path granted to the confined service.
    pub path: PathBuf,
    /// Mount access mode (`read_only` or `read_write`).
    #[serde(default)]
    pub access: FileserverMountAccess,
}

/// Explicit runtime activation parameters for [`RootBindingMode::Active`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootActivationOptions {
    /// Service mount access (`read_only` or `read_write`; defaults to `read_only`).
    #[serde(default)]
    pub access: FileserverMountAccess,
    /// Explicit outbound network grant (bounded to manifest `network_domains`).
    #[serde(default)]
    pub allow_network: bool,
    /// Explicit Host Mount Grant IDs authorized for this package.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_grant_ids: Vec<String>,
    /// Optional per-Workstream allowed mount paths.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_mounts: Vec<String>,
    /// Explicit user-approved host directory grants scoped to confined `fileserver` services.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grant_dirs: Vec<FileserverGrantDir>,
    /// Explicit permission for confined `fileserver` services to connect to local Unix sockets.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_local_unix_sockets: bool,
}

/// Legacy alias retained for concise migration across callers.
pub type RootFileserverActivation = RootActivationOptions;

/// Durable binding record authorizing Root exposure for one installed Quartermaster package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootPackageBinding {
    /// Canonical package identifier.
    pub package_id: String,
    /// Unified three-state binding mode (`catalog`, `manuals`, or `active`).
    pub mode: RootBindingMode,
    /// Service mount access (`read_only` or `read_write`; defaults to `read_only`).
    #[serde(default)]
    pub access: FileserverMountAccess,
    /// Explicit outbound network grant (bounded to manifest `network_domains`).
    #[serde(default)]
    pub allow_network: bool,
    /// Explicit Host Mount Grant IDs authorized for this package.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_grant_ids: Vec<String>,
    /// Optional per-Workstream allowed mount paths.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_mounts: Vec<String>,
    /// Explicit user-approved host directory grants scoped to confined `fileserver` services.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grant_dirs: Vec<FileserverGrantDir>,
    /// Explicit permission for confined `fileserver` services to connect to local Unix sockets.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_local_unix_sockets: bool,
    /// UTC timestamp when this binding was last modified.
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

impl RootPackageBinding {
    /// Constructs a zero-authority `Catalog` binding snapshot for an unbound package.
    pub fn catalog_default(
        package_id: impl Into<String>,
        updated_at: chrono::DateTime<chrono::Utc>,
    ) -> Self {
        Self {
            package_id: package_id.into(),
            mode: RootBindingMode::Catalog,
            access: FileserverMountAccess::ReadOnly,
            allow_network: false,
            host_grant_ids: Vec::new(),
            allowed_mounts: Vec::new(),
            grant_dirs: Vec::new(),
            allow_local_unix_sockets: false,
            updated_at,
        }
    }

    /// Extracts the runtime activation parameters carried by this binding.
    pub fn activation_options(&self) -> RootActivationOptions {
        RootActivationOptions {
            access: self.access,
            allow_network: self.allow_network,
            host_grant_ids: self.host_grant_ids.clone(),
            allowed_mounts: self.allowed_mounts.clone(),
            grant_dirs: self.grant_dirs.clone(),
            allow_local_unix_sockets: self.allow_local_unix_sockets,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RootBindingsFileV2 {
    schema_version: u16,
    #[serde(default)]
    bindings: BTreeMap<String, RootPackageBinding>,
}

impl Default for RootBindingsFileV2 {
    fn default() -> Self {
        Self {
            schema_version: ROOT_BINDINGS_SCHEMA_VERSION,
            bindings: BTreeMap::new(),
        }
    }
}

#[derive(Deserialize)]
struct SchemaProbe {
    schema_version: u16,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LegacyRootBindingModeV1 {
    SkillsOnly,
    Mcp2fs,
    Mcp2fsCalls,
    Active,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyRootFileserverActivationV1 {
    #[serde(default)]
    access: FileserverMountAccess,
    #[serde(default)]
    allow_network: bool,
    #[serde(default)]
    host_grant_ids: Vec<String>,
    #[serde(default)]
    grant_dirs: Vec<FileserverGrantDir>,
    #[serde(default)]
    allow_local_unix_sockets: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyRootPackageBindingV1 {
    package_id: String,
    mode: LegacyRootBindingModeV1,
    #[serde(default)]
    fileserver: Option<LegacyRootFileserverActivationV1>,
    updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyRootBindingsFileV1 {
    schema_version: u16,
    #[serde(default)]
    bindings: BTreeMap<String, LegacyRootPackageBindingV1>,
}

fn migrate_v1_binding(legacy: LegacyRootPackageBindingV1) -> RootPackageBinding {
    match legacy.mode {
        LegacyRootBindingModeV1::SkillsOnly => RootPackageBinding {
            package_id: legacy.package_id,
            mode: RootBindingMode::Manuals,
            access: FileserverMountAccess::ReadOnly,
            allow_network: false,
            host_grant_ids: Vec::new(),
            allowed_mounts: Vec::new(),
            grant_dirs: Vec::new(),
            allow_local_unix_sockets: false,
            updated_at: legacy.updated_at,
        },
        LegacyRootBindingModeV1::Mcp2fs => RootPackageBinding {
            package_id: legacy.package_id,
            mode: RootBindingMode::Active,
            access: FileserverMountAccess::ReadOnly,
            allow_network: false,
            host_grant_ids: Vec::new(),
            allowed_mounts: Vec::new(),
            grant_dirs: Vec::new(),
            allow_local_unix_sockets: false,
            updated_at: legacy.updated_at,
        },
        LegacyRootBindingModeV1::Mcp2fsCalls => RootPackageBinding {
            package_id: legacy.package_id,
            mode: RootBindingMode::Active,
            access: FileserverMountAccess::ReadWrite,
            allow_network: false,
            host_grant_ids: Vec::new(),
            allowed_mounts: Vec::new(),
            grant_dirs: Vec::new(),
            allow_local_unix_sockets: false,
            updated_at: legacy.updated_at,
        },
        LegacyRootBindingModeV1::Active => {
            // Legacy fileserver bindings retain their explicit access/network/grants;
            // legacy MCP/tool/skill `active` bindings default conservatively to ReadOnly + no network.
            let (access, allow_network, host_grant_ids, grant_dirs, allow_local_unix_sockets) =
                match legacy.fileserver {
                    Some(fs) => (
                        fs.access,
                        fs.allow_network,
                        fs.host_grant_ids,
                        fs.grant_dirs,
                        fs.allow_local_unix_sockets,
                    ),
                    None => (
                        FileserverMountAccess::ReadOnly,
                        false,
                        Vec::new(),
                        Vec::new(),
                        false,
                    ),
                };
            RootPackageBinding {
                package_id: legacy.package_id,
                mode: RootBindingMode::Active,
                access,
                allow_network,
                host_grant_ids,
                allowed_mounts: Vec::new(),
                grant_dirs,
                allow_local_unix_sockets,
                updated_at: legacy.updated_at,
            }
        }
    }
}

impl PackageService {
    /// Reads durable Root package bindings from `store_root/root-bindings.json` without modifying the store.
    ///
    /// Legacy `schema_version = 1` records are migrated deterministically in memory.
    pub fn load_root_bindings_from_store(store_root: &Path) -> Result<Vec<RootPackageBinding>> {
        if !store_root.exists() {
            return Ok(Vec::new());
        }
        ensure_owned_directory(store_root, "Package Store root is not an owned directory")?;
        let (file, _migrated) = read_root_bindings_file(store_root)?;
        Ok(file.bindings.into_values().collect())
    }

    /// Lists all Root package bindings currently saved for this Package Service.
    pub fn list_root_bindings(&self) -> Result<Vec<RootPackageBinding>> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _transaction = self.refresh()?;
        let bindings = self.load_bindings_under_lock()?;
        Ok(bindings.into_values().collect())
    }

    /// Returns the active Root binding for `package_id`, if present.
    pub fn root_binding(&self, package_id: &str) -> Result<Option<RootPackageBinding>> {
        validate_package_id(package_id)?;
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _transaction = self.refresh()?;
        let bindings = self.load_bindings_under_lock()?;
        Ok(bindings.get(package_id).cloned())
    }

    /// Saves or updates a Root binding (`Catalog`, `Manuals`, or `Active`) for an installed package.
    pub fn bind_for_root(
        &self,
        package_id: &str,
        mode: RootBindingMode,
        activation: Option<RootActivationOptions>,
    ) -> Result<RootPackageBinding> {
        validate_package_id(package_id)?;
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _transaction = self.refresh()?;
        self.bind_for_root_locked(package_id, mode, activation)
    }

    pub(super) fn bind_for_root_locked(
        &self,
        package_id: &str,
        mode: RootBindingMode,
        activation: Option<RootActivationOptions>,
    ) -> Result<RootPackageBinding> {
        validate_package_id(package_id)?;
        let catalog = self.cached_catalog();
        let record = catalog
            .packages
            .get(package_id)
            .filter(|record| record.state == PackageState::Installed)
            .with_context(|| format!("package `{package_id}` is not installed"))?;
        let effective_activation =
            validate_and_normalize_binding_options(record, mode, activation)?;

        let mut bindings = self.load_bindings_under_lock()?;
        if mode == RootBindingMode::Catalog {
            let existed = bindings.remove(package_id).is_some();
            if existed {
                self.save_bindings_under_lock(&bindings)?;
            }
            let default_binding =
                RootPackageBinding::catalog_default(package_id, chrono::Utc::now());
            self.events.emit(
                PackageEventKind::BindingChanged,
                package_id,
                Some(record.revision.clone()),
                Some(RootBindingMode::Catalog),
                Some("binding set to catalog".to_string()),
            );
            return Ok(default_binding);
        }

        ensure_no_manual_collision(&catalog, &bindings, record)?;

        let binding = RootPackageBinding {
            package_id: package_id.to_string(),
            mode,
            access: effective_activation.access,
            allow_network: effective_activation.allow_network,
            host_grant_ids: effective_activation.host_grant_ids,
            allowed_mounts: effective_activation.allowed_mounts,
            grant_dirs: effective_activation.grant_dirs,
            allow_local_unix_sockets: effective_activation.allow_local_unix_sockets,
            updated_at: chrono::Utc::now(),
        };
        bindings.insert(package_id.to_string(), binding.clone());
        self.save_bindings_under_lock(&bindings)?;
        self.events.emit(
            PackageEventKind::BindingChanged,
            package_id,
            Some(record.revision.clone()),
            Some(mode),
            Some(format!(
                "binding set to {} (access={}, allow_network={})",
                mode.as_str(),
                binding.access.as_str(),
                binding.allow_network
            )),
        );
        Ok(binding)
    }

    /// Removes any Root binding for `package_id` (returning to `Catalog`), returning whether a binding existed.
    pub fn unbind_for_root(&self, package_id: &str) -> Result<bool> {
        validate_package_id(package_id)?;
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _transaction = self.refresh()?;
        let existed = self.unbind_after_uninstall_locked(package_id)?;
        if existed {
            self.events.emit(
                PackageEventKind::BindingChanged,
                package_id,
                None,
                Some(RootBindingMode::Catalog),
                Some("binding removed".to_string()),
            );
        }
        Ok(existed)
    }

    pub(super) fn unbind_after_uninstall_locked(&self, package_id: &str) -> Result<bool> {
        let mut bindings = self.load_bindings_under_lock()?;
        let existed = bindings.remove(package_id).is_some();
        if existed {
            self.save_bindings_under_lock(&bindings)?;
        }
        Ok(existed)
    }

    pub(super) fn load_bindings_under_lock(&self) -> Result<BTreeMap<String, RootPackageBinding>> {
        if let Some(root) = self.store.disk_root() {
            let (file, migrated) = read_root_bindings_file(root)?;
            if migrated {
                // One-way atomic migration to schema_version = 2 while holding store lock.
                persist_root_bindings_file(root, &file)?;
            }
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .root_bindings = file.bindings.clone();
            Ok(file.bindings)
        } else {
            Ok(self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .root_bindings
                .clone())
        }
    }

    fn save_bindings_under_lock(
        &self,
        bindings: &BTreeMap<String, RootPackageBinding>,
    ) -> Result<()> {
        if let Some(root) = self.store.disk_root() {
            let file = RootBindingsFileV2 {
                schema_version: ROOT_BINDINGS_SCHEMA_VERSION,
                bindings: bindings.clone(),
            };
            persist_root_bindings_file(root, &file)?;
        }
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .root_bindings = bindings.clone();
        Ok(())
    }
}

fn validate_and_normalize_binding_options(
    record: &PackageRecord,
    mode: RootBindingMode,
    activation: Option<RootActivationOptions>,
) -> Result<RootActivationOptions> {
    match mode {
        RootBindingMode::Catalog | RootBindingMode::Manuals => {
            if let Some(opts) = activation {
                ensure!(
                    opts.access == FileserverMountAccess::ReadOnly
                        && !opts.allow_network
                        && opts.host_grant_ids.is_empty()
                        && opts.allowed_mounts.is_empty()
                        && opts.grant_dirs.is_empty()
                        && !opts.allow_local_unix_sockets,
                    "{} binding must not grant runtime access, network, mounts, or host directories",
                    mode.as_str()
                );
            }
            Ok(RootActivationOptions::default())
        }
        RootBindingMode::Active => {
            let mut opts = activation.unwrap_or_default();
            ensure!(
                !opts.allow_network || record.facets.allows_network(),
                "package `{}` does not declare `allow_network = true` on any command or service",
                record.id
            );
            if opts.access == FileserverMountAccess::ReadWrite {
                ensure!(
                    record.facets.has_services(),
                    "read_write service access only applies to packages with a `services` facet"
                );
            }
            for grant_id in &opts.host_grant_ids {
                ensure!(
                    !grant_id.is_empty()
                        && grant_id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
                    "invalid host_grant_id `{grant_id}`"
                );
            }
            for mount in &opts.allowed_mounts {
                validate_allowed_mount_path(mount)?;
            }
            if !opts.grant_dirs.is_empty() || opts.allow_local_unix_sockets {
                ensure!(
                    record.facets.has_ap_services(),
                    "fileserver grant directories and local Unix socket permissions only apply to packages with an `ap` service facet"
                );
                let mut normalized_dirs: Vec<FileserverGrantDir> =
                    Vec::with_capacity(opts.grant_dirs.len());
                for grant_dir in &opts.grant_dirs {
                    let canonical = validate_fileserver_grant_dir(&grant_dir.path)?;
                    if let Some(existing) = normalized_dirs
                        .iter()
                        .find(|existing| existing.path == canonical)
                    {
                        ensure!(
                            existing.access == grant_dir.access,
                            "conflicting access modes for fileserver grant directory `{}`",
                            canonical.display()
                        );
                    } else {
                        normalized_dirs.push(FileserverGrantDir {
                            path: canonical,
                            access: grant_dir.access,
                        });
                    }
                }
                opts.grant_dirs = normalized_dirs;
            }
            Ok(opts)
        }
    }
}

fn validate_allowed_mount_path(path: &str) -> Result<()> {
    ensure!(
        path.starts_with('/')
            && !path.contains(['\0', '\n', '\r'])
            && path == path.trim()
            && !path.split('/').any(|seg| matches!(seg, "." | "..")),
        "invalid allowed_mounts namespace path `{path}`"
    );
    Ok(())
}

fn ensure_no_manual_collision(
    catalog: &PackageCatalog,
    bindings: &BTreeMap<String, RootPackageBinding>,
    candidate: &PackageRecord,
) -> Result<()> {
    let candidate_manuals: BTreeSet<&str> = candidate
        .facets
        .manuals
        .iter()
        .map(|export| export.skill_id.as_str())
        .collect();
    if candidate_manuals.is_empty() {
        return Ok(());
    }

    for record in catalog.packages.values() {
        if record.id == candidate.id || record.state != PackageState::Installed {
            continue;
        }
        let is_bound_in_root = (record.kind == PackageKind::Preinstalled
            && !record.facets.has_runtime_capabilities())
            || bindings
                .get(&record.id)
                .is_some_and(|binding| binding.mode != RootBindingMode::Catalog);
        if !is_bound_in_root {
            continue;
        }
        for export in &record.facets.manuals {
            if candidate_manuals.contains(export.skill_id.as_str()) {
                bail!(
                    "package `{}` exports manual `{}` which collides with already bound package `{}`",
                    candidate.id,
                    export.skill_id,
                    record.id
                );
            }
        }
    }
    Ok(())
}

fn bindings_path(store_root: &Path) -> PathBuf {
    store_root.join(ROOT_BINDINGS_FILE)
}

fn read_root_bindings_file(store_root: &Path) -> Result<(RootBindingsFileV2, bool)> {
    let path = bindings_path(store_root);
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            ensure!(
                meta.file_type().is_file() && !meta.file_type().is_symlink(),
                "root bindings path is not an owned regular file"
            );
            ensure!(
                meta.len() <= MAX_ROOT_BINDINGS_BYTES,
                "root bindings file exceeds maximum size"
            );
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok((RootBindingsFileV2::default(), false));
        }
        Err(err) => return Err(err).context("inspect root bindings file"),
    }
    ensure_owned_file(&path, "root bindings file is not owned cleanly")?;
    let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    let probe: SchemaProbe =
        serde_json::from_slice(&bytes).context("parse root-bindings.json schema_version")?;
    match probe.schema_version {
        ROOT_BINDINGS_SCHEMA_VERSION => {
            let parsed: RootBindingsFileV2 =
                serde_json::from_slice(&bytes).context("parse v2 root-bindings.json")?;
            validate_binding_map(&parsed.bindings)?;
            Ok((parsed, false))
        }
        LEGACY_ROOT_BINDINGS_SCHEMA_VERSION => {
            let legacy: LegacyRootBindingsFileV1 =
                serde_json::from_slice(&bytes).context("parse legacy v1 root-bindings.json")?;
            ensure!(
                legacy.schema_version == LEGACY_ROOT_BINDINGS_SCHEMA_VERSION,
                "unexpected legacy root-bindings schema_version"
            );
            let mut migrated = BTreeMap::new();
            for (key, entry) in legacy.bindings {
                validate_package_id(&key)?;
                ensure!(
                    key == entry.package_id,
                    "mismatched package_id key `{key}` in legacy root-bindings.json"
                );
                migrated.insert(key, migrate_v1_binding(entry));
            }
            validate_binding_map(&migrated)?;
            Ok((
                RootBindingsFileV2 {
                    schema_version: ROOT_BINDINGS_SCHEMA_VERSION,
                    bindings: migrated,
                },
                true,
            ))
        }
        other => bail!("unsupported root-bindings schema_version {other}"),
    }
}

fn validate_binding_map(bindings: &BTreeMap<String, RootPackageBinding>) -> Result<()> {
    for (key, binding) in bindings {
        validate_package_id(key)?;
        ensure!(
            key == &binding.package_id,
            "mismatched package_id key `{key}` in root-bindings.json"
        );
        for mount in &binding.allowed_mounts {
            validate_allowed_mount_path(mount)?;
        }
    }
    Ok(())
}

fn persist_root_bindings_file(store_root: &Path, file: &RootBindingsFileV2) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(file)?;
    let temp = store_root.join(format!(
        "{ROOT_BINDINGS_FILE}.tmp.{}",
        uuid::Uuid::new_v4().simple()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut handle = options
        .open(&temp)
        .with_context(|| format!("open temporary root bindings file {}", temp.display()))?;
    handle.write_all(&bytes)?;
    handle.sync_all()?;
    drop(handle);

    let dest = bindings_path(store_root);
    fs::rename(&temp, &dest)
        .with_context(|| format!("replace root bindings file {}", dest.display()))?;
    File::open(store_root)?.sync_all()?;
    Ok(())
}
