//! Package Service (Quartermaster): unified composable package ownership, lifecycle,
//! three-state Root bindings, and hierarchical `/mnt/package` `aP` FileServer (ADR-0074).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use alan_ap::FileServer;
use alan_hostfs::{HostDirAccess, HostDirFs};
use anyhow::{Context, Result, bail, ensure};

mod backend;
mod bootstrap;
pub(crate) use bootstrap::PackageBootstrap;
mod commands;
mod diff;
mod events;
mod fs_safety;
mod grant_dir_guard;
mod hygiene;
mod inspection;
mod lockfile;
mod package_fs;
pub use inspection::validate_package_store_for_migration;
mod manifest;
mod manifest_validators;
mod materializer;
mod materializer_exports;
mod mcp_json;
mod remote;
mod remote_ops;
mod risk;
mod root_bindings;
mod staging_ops;
mod store;
mod sync;
pub mod tuf;
mod types;
mod views;
mod wire_docs;

pub use diff::{CapabilityDiff, compute_capability_diff, requested_access_for_facets};
pub use events::{PackageEvent, PackageEventKind};
pub use grant_dir_guard::{validate_fileserver_grant_dir, validate_fileserver_grant_dir_for_env};
pub use hygiene::{ManualFileDiff, diff_manual_trees, validate_manual_text_hygiene};
pub use mcp_json::{canonical_mcp_id, snapshots_from_mcp_json, snapshots_from_mcp_json_with_pins};
pub use package_fs::PackageFs;
pub use remote::{
    DEFAULT_REMOTE_ARTIFACT_MAX_BYTES, DEFAULT_REMOTE_MAX_FILES, DEFAULT_REMOTE_METADATA_MAX_BYTES,
    DEFAULT_REMOTE_TIMEOUT_SECS, ParsedPackageRef, RemoteFetchLimits, RemoteFetcher,
    StagedPackageReview, StagedRequester, StagedReviewKind, TapIndexDoc, TapMetaDoc, TapSearchHit,
    TapStatusDoc, TapTargetSummary, compute_package_tree_sha256, parse_package_ref,
    validate_tap_alias,
};
pub use risk::RunnerPinningNote;
pub use root_bindings::{
    FileserverGrantDir, FileserverMountAccess, RootActivationOptions, RootBindingMode,
    RootFileserverActivation, RootPackageBinding,
};
pub use tuf::{OFFICIAL_TAP_ALIAS, OFFICIAL_TAP_DEFAULT_URL, TapAttestationRef, TapTargetEntry};
pub use types::{
    CredentialProbe, FileserverPackageExport, FileserverTransportSpec, McpPackageExport,
    McpTransportSpec, PackageCatalog, PackageExport, PackageFacets, PackageKind, PackageRecord,
    PackageRiskFlag, PackageSnapshot, PackageSnapshotEntry, PackageState, ProviderAuthMode,
    ProviderPackageExport, ServicePackageExport, ServiceProtocol, ServiceTransportSpec,
    ToolPackageExport, validate_package_id,
};
pub use wire_docs::{
    PackageCapabilityBill, PackageCommand, PackageCommandResult, PackageItemCommand,
    PackageLockDoc, PackageLockEntry, PackageManifestDoc, PackageProvenance, PackageStatusDoc,
    PackageSyncEntry, RequiredSecretBill, RequiredSecretKind, SecretReadiness,
};

use backend::{PackageLeaseContent, PackageStoreBackend};
use events::PackageEventStream;
#[cfg(test)]
use materializer::PackageMaterializer;
use materializer::{fingerprint, validate_snapshot};
use store::PackageStore;
use sync::record_from_materialization;
pub(crate) use types::{
    LEGACY_PACKAGE_MATERIALIZER_VERSION, LEGACY_SKILL_MATERIALIZER_VERSION, MATERIALIZER_VERSION,
};

const MAX_COMMAND_BYTES: usize = 64 * 1024 * 1024;
const MAX_PACKAGES: usize = 4_096;
const MAX_RESULTS: usize = 128;

struct State {
    catalog: PackageCatalog,
    root_bindings: BTreeMap<String, RootPackageBinding>,
    taps: BTreeMap<String, remote::StoredTapRecord>,
    staged: BTreeMap<String, remote::StoredStagedEntry>,
    in_flight_requests: BTreeSet<String>,
    results: BTreeMap<String, PackageCommandResult>,
    result_order: Vec<String>,
    status: String,
    leases: BTreeMap<u64, (String, String)>,
    next_lease_id: u64,
}

/// Installed-package authority bound to an explicit store or owned temporary directory.
pub struct PackageService {
    store: PackageStoreBackend,
    _temporary_store: Option<crate::temporary_store::TemporaryStore>,
    state: Mutex<State>,
    operation: Mutex<()>,
    credential_probe: Mutex<Option<Arc<dyn CredentialProbe>>>,
    remote_fetcher: Mutex<Option<Arc<dyn RemoteFetcher>>>,
    events: PackageEventStream,
}

/// An immutable Package Service revision reference retained by a Process context.
pub struct PackageReferenceLease {
    service: Arc<PackageService>,
    lease: Option<store::PackageLease>,
    token: u64,
    record: PackageRecord,
    content: PackageLeaseContent,
}

impl std::fmt::Debug for PackageReferenceLease {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PackageReferenceLease")
            .field("token", &self.token)
            .field("record", &self.record)
            .finish_non_exhaustive()
    }
}

impl PackageReferenceLease {
    /// Returns the durable catalog record pinned by this immutable revision lease.
    pub fn record(&self) -> &PackageRecord {
        &self.record
    }

    /// Serves this immutable package `content/` directory over a read-only FileServer.
    pub fn file_server(&self) -> Result<Arc<dyn FileServer>> {
        match &self.content {
            PackageLeaseContent::Disk(content_root) => Ok(Arc::new(HostDirFs::new(
                content_root,
                HostDirAccess::ReadOnly,
            )?)),
            PackageLeaseContent::InMemory(files) => {
                let memfs = alan_ap::reference::MemFs::try_with_read_only_tree(
                    files
                        .iter()
                        .map(|(path, bytes)| (path.clone(), bytes.clone())),
                )
                .map_err(|error| anyhow::anyhow!("invalid in-memory package tree: {error:?}"))?;
                Ok(Arc::new(memfs))
            }
        }
    }

    /// Returns the canonical immutable disk `content/` directory for this package lease.
    pub(crate) fn disk_content_root(&self) -> Result<PathBuf> {
        let content_root = match &self.content {
            PackageLeaseContent::Disk(content_root) => content_root,
            PackageLeaseContent::InMemory(_) => {
                bail!("this package export requires a disk-backed Package Store revision");
            }
        };
        Ok(fs::canonicalize(content_root)?)
    }

    /// Resolves a content-relative file path strictly inside this immutable disk-backed revision.
    pub(crate) fn content_file_path(&self, relative_path: &str) -> Result<PathBuf> {
        let canonical_content = self.disk_content_root()?;
        let candidate = canonical_content.join(relative_path);
        let canonical_file = fs::canonicalize(&candidate).with_context(|| {
            format!(
                "missing materialized package file `{relative_path}` in `{}`",
                self.record.id
            )
        })?;
        ensure!(
            canonical_file.starts_with(&canonical_content),
            "package file `{relative_path}` escapes immutable revision"
        );
        ensure!(
            canonical_file.is_file(),
            "package file `{relative_path}` is not a regular file"
        );
        Ok(canonical_file)
    }

    #[cfg(test)]
    pub(crate) fn content_root(&self) -> &Path {
        match &self.content {
            PackageLeaseContent::Disk(content_root) => content_root,
            PackageLeaseContent::InMemory(_) => {
                panic!("in-memory package lease has no filesystem content_root")
            }
        }
    }

    pub(crate) fn skill_descriptor(
        &self,
        relative_root: &str,
    ) -> Result<alan_agent_engine::ProcessFileTree> {
        match &self.content {
            PackageLeaseContent::Disk(content_root) => {
                let root = content_root.join(relative_root);
                let canonical_content = fs::canonicalize(content_root)?;
                let canonical_root = fs::canonicalize(&root)?;
                ensure!(
                    canonical_root.starts_with(&canonical_content),
                    "package Skill descriptor escapes its immutable revision"
                );
                let source_leaf = canonical_root
                    .file_name()
                    .and_then(|name| name.to_str())
                    .context("package Skill descriptor root has no UTF-8 leaf")?;
                let snapshot = PackageSnapshot::from_directory_named(
                    &canonical_root,
                    source_leaf.to_string(),
                )?;
                alan_agent_engine::ProcessFileTree::new(
                    snapshot
                        .entries
                        .into_iter()
                        .map(|entry| (entry.path, entry.bytes))
                        .collect(),
                )
            }
            PackageLeaseContent::InMemory(files) => {
                let normalized = relative_root.trim_matches('/');
                let prefix = if normalized.is_empty() {
                    String::new()
                } else {
                    format!("{normalized}/")
                };
                let entries: BTreeMap<String, Vec<u8>> = files
                    .iter()
                    .filter_map(|(path, bytes)| {
                        path.strip_prefix(&prefix)
                            .map(|rel| (rel.to_string(), bytes.clone()))
                    })
                    .collect();
                ensure!(
                    !entries.is_empty(),
                    "in-memory package Skill descriptor `{relative_root}` is missing"
                );
                alan_agent_engine::ProcessFileTree::new(entries)
            }
        }
    }
}

impl Drop for PackageReferenceLease {
    fn drop(&mut self) {
        if let Err(error) = self.service.release(self.token, &mut self.lease) {
            tracing::error!(token = self.token, %error, "failed to release package reference");
        }
    }
}

impl std::fmt::Debug for PackageService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PackageService")
            .finish_non_exhaustive()
    }
}

impl PackageService {
    /// Opens (or initializes) a durable Package Service backed by `store_root`.
    pub fn open(store_root: PathBuf) -> Result<Arc<Self>> {
        Self::open_inner(store_root, None, None)
    }

    /// Creates an ephemeral disk-backed Package Service in an owned temporary store.
    pub fn ephemeral() -> Result<Arc<Self>> {
        let temporary = crate::temporary_store::TemporaryStore::new("package")?;
        let root = temporary.path().to_path_buf();
        Self::open_inner(root, Some(temporary), None)
    }

    /// Creates a purely in-memory Package Service with no disk backing.
    pub fn in_memory() -> Arc<Self> {
        let taps = remote::default_tap_map().unwrap_or_default();
        Arc::new(Self {
            store: PackageStoreBackend::InMemory(Mutex::new(BTreeMap::new())),
            _temporary_store: None,
            state: Mutex::new(State {
                catalog: PackageCatalog::default(),
                root_bindings: BTreeMap::new(),
                taps,
                staged: BTreeMap::new(),
                in_flight_requests: BTreeSet::new(),
                results: BTreeMap::new(),
                result_order: Vec::new(),
                status: "ready".to_string(),
                leases: BTreeMap::new(),
                next_lease_id: 1,
            }),
            operation: Mutex::new(()),
            credential_probe: Mutex::new(None),
            remote_fetcher: Mutex::new(None),
            events: PackageEventStream::new(),
        })
    }

    fn open_inner(
        store_root: PathBuf,
        temporary_store: Option<crate::temporary_store::TemporaryStore>,
        bootstrap: Option<Arc<bootstrap::BootstrapWait>>,
    ) -> Result<Arc<Self>> {
        let initial_bindings = Self::load_root_bindings_from_store(&store_root)?
            .into_iter()
            .map(|binding| (binding.package_id.clone(), binding))
            .collect();
        let (store, catalog) = PackageStore::open(store_root, bootstrap)?;
        let taps = remote::load_taps_store(store.root())?;
        let staged = remote::load_staged_store(store.root())?;
        Ok(Arc::new(Self {
            store: PackageStoreBackend::Disk(store),
            _temporary_store: temporary_store,
            state: Mutex::new(State {
                catalog,
                root_bindings: initial_bindings,
                taps,
                staged,
                in_flight_requests: BTreeSet::new(),
                results: BTreeMap::new(),
                result_order: Vec::new(),
                status: "ready".to_string(),
                leases: BTreeMap::new(),
                next_lease_id: 1,
            }),
            operation: Mutex::new(()),
            credential_probe: Mutex::new(None),
            remote_fetcher: Mutex::new(None),
            events: PackageEventStream::new(),
        }))
    }

    /// Attaches a read-only Host [`CredentialProbe`] for opaque boolean secret readiness.
    pub fn set_credential_probe(&self, probe: Arc<dyn CredentialProbe>) {
        *self
            .credential_probe
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(probe);
    }

    /// Builder helper attaching a read-only Host [`CredentialProbe`] and returning `self`.
    pub fn with_credential_probe(self: Arc<Self>, probe: Arc<dyn CredentialProbe>) -> Arc<Self> {
        self.set_credential_probe(probe);
        self
    }

    /// Emits a `service_status_changed` NDJSON event on `/mnt/package/events`.
    pub fn emit_service_status_changed(
        &self,
        package_id: &str,
        revision: Option<String>,
        detail: impl Into<String>,
    ) {
        self.events.emit(
            PackageEventKind::ServiceStatusChanged,
            package_id,
            revision,
            None,
            Some(detail.into()),
        );
    }

    /// Returns the hierarchical read-write/control [`PackageFs`] serving `/mnt/package`.
    pub fn file_server(self: &Arc<Self>) -> Arc<dyn FileServer> {
        Arc::new(PackageFs::new(self.clone()))
    }

    /// Reads the current shared catalog under its cross-process transaction lock.
    pub fn catalog(&self) -> Result<PackageCatalog> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _transaction = self.refresh()?;
        Ok(self.cached_catalog())
    }

    /// Lists all active installed packages exporting at least one `llm_drivers` entry.
    pub fn list_provider_packages(&self) -> Result<Vec<(PackageRecord, ProviderPackageExport)>> {
        let catalog = self.catalog()?;
        let mut out = Vec::new();
        for record in catalog
            .packages
            .into_values()
            .filter(|record| record.state == PackageState::Installed)
        {
            for driver in &record.facets.llm_drivers {
                out.push((record.clone(), driver.clone()));
            }
        }
        Ok(out)
    }

    /// Resolves an installed `llm_drivers` preset by `"pkg:<package-id>"`,
    /// `"pkg:<package-id>/<provider-id>"`, `<provider-id>`, or protocol.
    pub fn resolve_provider_package(
        &self,
        selector: &str,
    ) -> Result<(PackageRecord, ProviderPackageExport)> {
        let trimmed = selector.trim();
        let catalog = self.catalog()?;
        if let Some(reference) = trimmed.strip_prefix("pkg:") {
            let (package_id, selected_driver) = match reference.split_once('/') {
                Some((package_id, provider_id)) => (package_id, Some(provider_id)),
                None => (reference, None),
            };
            validate_package_id(package_id)?;
            let record = catalog
                .packages
                .get(package_id)
                .filter(|record| record.state == PackageState::Installed)
                .cloned()
                .with_context(|| format!("provider package `{package_id}` is not installed"))?;
            ensure!(
                !record.facets.llm_drivers.is_empty(),
                "package `{package_id}` does not declare any `llm_drivers` facet"
            );
            if let Some(provider_id) = selected_driver {
                let driver = record
                    .facets
                    .llm_drivers
                    .iter()
                    .find(|driver| driver.provider_id == provider_id)
                    .cloned()
                    .with_context(|| {
                        format!("package `{package_id}` does not export llm_driver `{provider_id}`")
                    })?;
                return Ok((record, driver));
            }
            ensure!(
                record.facets.llm_drivers.len() == 1,
                "package `{package_id}` exports multiple `llm_drivers`; select one with `pkg:{package_id}/<provider-id>`"
            );
            let driver = record.facets.llm_drivers[0].clone();
            return Ok((record, driver));
        }

        let normalized_proto =
            alan_llm::routing::ProtocolDriver::from_name(trimmed).map(|d| d.as_str().to_string());
        let mut matches = Vec::new();
        for record in catalog
            .packages
            .into_values()
            .filter(|record| record.state == PackageState::Installed)
        {
            for driver in &record.facets.llm_drivers {
                let matches_id = driver.provider_id == trimmed;
                let matches_proto = driver.protocol == trimmed
                    || normalized_proto
                        .as_deref()
                        .is_some_and(|p| p == driver.protocol);
                if matches_id || matches_proto {
                    matches.push((record.clone(), driver.clone()));
                }
            }
        }
        ensure!(
            matches.len() <= 1,
            "multiple installed llm_driver packages match `{trimmed}`; select one with `pkg:<package-id>`"
        );
        matches
            .pop()
            .with_context(|| format!("no installed llm_driver package matches `{trimmed}`"))
    }

    fn refresh(&self) -> Result<Option<store::PackageStoreLock>> {
        let transaction = self.store.transaction()?;
        if let Some(catalog) = self.store.load()? {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).catalog = catalog;
        }
        if let Some(root) = self.store.disk_root() {
            let taps = remote::load_taps_store(root)?;
            let staged = remote::load_staged_store(root)?;
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.taps = taps;
            state.staged = staged;
        }
        Ok(transaction)
    }

    fn cached_catalog(&self) -> PackageCatalog {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .catalog
            .clone()
    }

    pub(crate) fn seed_preinstalled(
        &self,
        package_id: &str,
        snapshot: PackageSnapshot,
    ) -> Result<()> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _transaction = self.refresh()?;
        validate_package_id(package_id)?;
        validate_snapshot(&snapshot)?;
        let revision = fingerprint(&snapshot)?;
        let existing = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .catalog
            .packages
            .get(package_id)
            .cloned();
        match existing.as_ref() {
            Some(record) if record.kind != PackageKind::Preinstalled => {
                bail!("package id `{package_id}` is occupied by an operator package")
            }
            Some(record) if record.revision == revision => return Ok(()),
            _ => {}
        }
        if existing.is_none() {
            ensure!(
                self.cached_catalog().packages.len() < MAX_PACKAGES,
                "package catalog is full"
            );
        }
        let materialization = self.store.materialize(package_id, &revision, &snapshot)?;
        let reference_count = existing.as_ref().map_or(0, |record| record.reference_count);
        let now = chrono::Utc::now();
        self.publish_record(record_from_materialization(
            package_id.to_string(),
            revision,
            PackageKind::Preinstalled,
            reference_count,
            existing.as_ref().map_or(now, |record| record.created_at),
            now,
            materialization,
        ))?;
        self.gc_package_revisions_after_commit(package_id, "seed preinstalled package");
        Ok(())
    }

    /// Resolves and verifies one currently active installed/preinstalled package record.
    pub fn resolve(&self, package_id: &str) -> Result<PackageRecord> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _transaction = self.refresh()?;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let record = state
            .catalog
            .packages
            .get(package_id)
            .filter(|record| record.state == PackageState::Installed)
            .cloned()
            .with_context(|| format!("package `{package_id}` is not installed"))?;
        self.store.verify_revision(&record)?;
        Ok(record)
    }

    /// Acquires an immutable revision reference lease for `package_id`.
    pub fn acquire(self: &Arc<Self>, package_id: &str) -> Result<Arc<PackageReferenceLease>> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _transaction = self.refresh()?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut record = state
            .catalog
            .packages
            .get(package_id)
            .filter(|record| record.state == PackageState::Installed)
            .cloned()
            .with_context(|| format!("package `{package_id}` is not installed"))?;
        self.store.verify_revision(&record)?;
        let lease = self.store.lease(package_id, &record.revision)?;
        let token = state.next_lease_id;
        record.reference_count = record
            .reference_count
            .checked_add(1)
            .context("package reference count overflow")?;
        let mut next = state.catalog.clone();
        next.generation = next.generation.saturating_add(1);
        next.packages.insert(package_id.to_string(), record.clone());
        self.store.persist_catalog(&next)?;
        state.catalog = next;
        state.next_lease_id = state.next_lease_id.saturating_add(1);
        state
            .leases
            .insert(token, (package_id.to_string(), record.revision.clone()));
        Ok(Arc::new(PackageReferenceLease {
            service: self.clone(),
            lease,
            token,
            content: self.store.lease_content(package_id, &record.revision)?,
            record,
        }))
    }

    fn install(
        &self,
        request_id: String,
        package_id: String,
        snapshot: PackageSnapshot,
    ) -> Result<PackageCommandResult> {
        let revision = fingerprint(&snapshot)?;
        if let Some(existing) = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .catalog
            .packages
            .get(&package_id)
            .cloned()
        {
            if existing.revision == revision
                && existing.kind == PackageKind::Installed
                && existing.state == PackageState::Installed
            {
                let mut res =
                    PackageCommandResult::base(request_id, true, "install", "already installed");
                res.package = Some(existing);
                return Ok(res);
            }
            bail!("package id `{package_id}` is already occupied; choose another explicit --name");
        }
        ensure!(
            self.cached_catalog().packages.len() < MAX_PACKAGES,
            "package catalog is full"
        );
        let materialization = self.store.materialize(&package_id, &revision, &snapshot)?;
        let now = chrono::Utc::now();
        let record = record_from_materialization(
            package_id.clone(),
            revision.clone(),
            PackageKind::Installed,
            0,
            now,
            now,
            materialization,
        );
        self.publish_record(record.clone())?;
        self.gc_package_revisions_after_commit(&package_id, "install package");
        self.events.emit(
            PackageEventKind::Installed,
            &package_id,
            Some(revision),
            Some(RootBindingMode::Catalog),
            Some("installed".to_string()),
        );
        let mut res = PackageCommandResult::base(request_id, true, "install", "installed");
        res.package = Some(record);
        Ok(res)
    }

    fn upgrade(
        &self,
        request_id: String,
        package_id: String,
        snapshot: PackageSnapshot,
    ) -> Result<PackageCommandResult> {
        let existing = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .catalog
            .packages
            .get(&package_id)
            .cloned()
            .with_context(|| format!("package `{package_id}` is not installed"))?;
        ensure!(
            existing.kind == PackageKind::Installed,
            "preinstalled package cannot be upgraded by an operator"
        );
        ensure!(
            existing.state == PackageState::Installed,
            "retiring package cannot be upgraded"
        );
        let revision = fingerprint(&snapshot)?;
        if revision == existing.revision {
            let mut res =
                PackageCommandResult::base(request_id, true, "upgrade", "already current");
            res.package = Some(existing);
            return Ok(res);
        }

        // Preview in memory first to compute CapabilityDiff + readable `/man` diffs before commit.
        let (preview_files, preview_mat) = materializer::materialize_in_memory(&snapshot)?;
        let now = chrono::Utc::now();
        let preview_record = record_from_materialization(
            package_id.clone(),
            revision.clone(),
            PackageKind::Installed,
            existing.reference_count,
            existing.created_at,
            now,
            preview_mat,
        );
        let old_bill = existing.facets.capability_bill(&existing.risk_flags);
        let new_bill = preview_record
            .facets
            .capability_bill(&preview_record.risk_flags);
        let diff = compute_capability_diff(&old_bill, &new_bill);
        let old_manuals = self.read_package_manual_texts_locked(&existing)?;
        let new_manuals =
            staging_ops::extract_manual_texts_from_content(&preview_record.facets, &preview_files);
        let manual_diffs = diff_manual_trees(&old_manuals, &new_manuals);
        let pinning_notes = risk::analyze_runner_pinning(&preview_record.facets, &preview_files);

        let is_bound = self
            .load_bindings_under_lock()?
            .get(&package_id)
            .map(|b| b.mode)
            .is_some_and(|mode| mode != RootBindingMode::Catalog);
        if diff.expands_authority && is_bound {
            return self.hold_expanding_upgrade_locked(
                request_id,
                preview_record,
                snapshot,
                diff,
                manual_diffs,
                pinning_notes,
                StagedRequester::Operator,
            );
        }

        let materialization = self.store.materialize(&package_id, &revision, &snapshot)?;
        let record = record_from_materialization(
            package_id.clone(),
            revision.clone(),
            PackageKind::Installed,
            existing.reference_count,
            existing.created_at,
            now,
            materialization,
        );
        self.publish_record(record.clone())?;
        self.clear_pending_upgrades_for_locked(&package_id)?;
        self.gc_package_revisions_after_commit(&package_id, "upgrade package");
        self.events.emit(
            PackageEventKind::Upgraded,
            &package_id,
            Some(revision),
            None,
            Some("upgraded".to_string()),
        );
        let mut res = PackageCommandResult::base(request_id, true, "upgrade", "upgraded");
        res.package = Some(record);
        res.capability_diff = Some(diff);
        res.manual_diffs = manual_diffs;
        res.pinning_notes = pinning_notes;
        Ok(res)
    }

    /// Retires an obsolete product-owned package without touching operator packages.
    pub(crate) fn retire_preinstalled(&self, package_id: &str) -> Result<()> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _transaction = self.refresh()?;
        if self
            .cached_catalog()
            .packages
            .get(package_id)
            .is_some_and(|record| {
                record.kind == PackageKind::Preinstalled && record.state == PackageState::Installed
            })
        {
            self.remove_package(
                String::new(),
                package_id.to_string(),
                PackageKind::Preinstalled,
            )?;
        }
        Ok(())
    }

    fn remove_package(
        &self,
        request_id: String,
        package_id: String,
        expected_kind: PackageKind,
    ) -> Result<PackageCommandResult> {
        let mut next = self.cached_catalog();
        let existing = next
            .packages
            .get(&package_id)
            .cloned()
            .with_context(|| format!("package `{package_id}` is not installed"))?;
        ensure!(
            existing.kind == expected_kind,
            "package kind does not permit this removal"
        );
        let revision = existing.revision.clone();
        let retained = existing.reference_count > 0;
        let retained_record = if retained {
            let mut record = existing;
            record.state = PackageState::Retiring;
            next.packages.insert(package_id.clone(), record.clone());
            Some(record)
        } else {
            next.packages.remove(&package_id);
            None
        };
        next.generation = next.generation.saturating_add(1);
        let staged_revisions = if retained {
            None
        } else {
            self.store.stage_package_revisions(&package_id)?
        };
        if let Err(error) = self.store.persist_catalog(&next) {
            self.store
                .rollback_staged_package_revisions(staged_revisions.as_ref(), error)?;
        }
        self.state.lock().unwrap_or_else(|e| e.into_inner()).catalog = next.clone();
        if let Some(root) = self.store.disk_root() {
            let _ = lockfile::persist_lockfile(root, &next);
        }
        self.store
            .discard_staged_package_revisions(staged_revisions);
        if !retained {
            self.store.remove_in_memory_revisions(&package_id);
        }
        if expected_kind == PackageKind::Installed {
            self.unbind_after_uninstall_locked(&package_id)?;
            let _ = self.clear_pending_upgrades_for_locked(&package_id);
        }
        self.events.emit(
            if retained {
                PackageEventKind::Retiring
            } else {
                PackageEventKind::Uninstalled
            },
            &package_id,
            Some(revision),
            Some(RootBindingMode::Catalog),
            Some(if retained { "retiring" } else { "uninstalled" }.to_string()),
        );
        let mut res = PackageCommandResult::base(
            request_id,
            true,
            "uninstall",
            if retained { "retiring" } else { "uninstalled" },
        );
        res.package = retained_record;
        Ok(res)
    }

    fn release(&self, token: u64, lease: &mut Option<store::PackageLease>) -> Result<()> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let _transaction = self.refresh()?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some((package_id, _revision)) = state.leases.get(&token).cloned() else {
            return Ok(());
        };
        let Some(mut record) = state.catalog.packages.get(&package_id).cloned() else {
            return Ok(());
        };
        record.reference_count = record.reference_count.saturating_sub(1);
        let mut next = state.catalog.clone();
        next.generation = next.generation.saturating_add(1);
        let remove_package = record.state == PackageState::Retiring && record.reference_count == 0;
        let revision = record.revision.clone();
        if remove_package {
            next.packages.remove(&package_id);
        } else {
            next.packages.insert(package_id.clone(), record);
        }
        let staged_revisions = if remove_package {
            self.store.stage_package_revisions(&package_id)?
        } else {
            None
        };
        if let Err(error) = self.store.persist_catalog(&next) {
            self.store
                .rollback_staged_package_revisions(staged_revisions.as_ref(), error)?;
        }
        state.catalog = next;
        state.leases.remove(&token);
        lease.take();
        let catalog = state.catalog.clone();
        drop(state);
        if remove_package {
            self.store
                .discard_staged_package_revisions(staged_revisions);
            self.store.remove_in_memory_revisions(&package_id);
            self.events.emit(
                PackageEventKind::Uninstalled,
                &package_id,
                Some(revision),
                Some(RootBindingMode::Catalog),
                Some("retired".to_string()),
            );
        } else {
            self.store.gc_unreferenced_revisions(&catalog)?;
        }
        Ok(())
    }

    fn gc_package_revisions(&self, package_id: &str) -> Result<()> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let catalog = state.catalog.clone();
        drop(state);
        self.store.gc_package_revisions(package_id, &catalog)
    }

    fn gc_package_revisions_after_commit(&self, package_id: &str, action: &str) {
        if let Err(error) = self.gc_package_revisions(package_id) {
            tracing::warn!(
                package_id,
                action,
                error = %error,
                "Package revision cleanup failed after catalog commit; leaving stale revisions for later recovery"
            );
        }
    }

    fn publish_record(&self, record: PackageRecord) -> Result<()> {
        let mut next = self.cached_catalog();
        ensure!(
            next.packages.contains_key(&record.id) || next.packages.len() < MAX_PACKAGES,
            "package catalog is full"
        );
        next.generation = next.generation.saturating_add(1);
        next.packages.insert(record.id.clone(), record);
        self.store.persist_catalog(&next)?;
        if let Some(root) = self.store.disk_root() {
            lockfile::persist_lockfile(root, &next)?;
        }
        self.state.lock().unwrap_or_else(|e| e.into_inner()).catalog = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
