//! Read-only `/mnt/catalog` Workstation discovery FileServer and logical target resolver.
//!
//! Exposes logical metadata for known Workstation repositories, mounted FileServers, installed
//! services, and active Workstream summaries using logical catalog identifiers and `alan9`
//! namespace paths only (never raw Host OS paths).

mod fs;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

use alan_ap::{ErrorCode, FileServer, InProcessTransport};
use alan_kernel::{Access, LiveNamespace, Pid, Resolved};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::agent_runtime::AgentRuntimeService;
use crate::control_fs::{ManagerState, UnitStatus};
use crate::host_mount::is_unambiguous_layer1_relative_components;
use crate::runtime::embed_mounts::RESERVED_MNT_ROOTS;
use crate::{
    CatalogWorkstationRepoHint, FileserverManager, HostMountService, LocalEntryService,
    PackageKind, PackageRiskFlag, PackageService, PackageState, RootBindingMode,
    WORKSTATION_MOUNT_PATH,
};

/// Canonical `alan9` namespace mount path for the read-only discovery catalog.
pub const MOUNT_PATH: &str = "/mnt/catalog";
/// Logical schema version emitted by `/mnt/catalog/*.json` documents.
pub const SCHEMA_VERSION: u32 = 1;

const REPO_CACHE_TTL: Duration = Duration::from_secs(5);
const MAX_CATALOG_REPOS: usize = 256;

/// Live availability status of `Personal` Root's `/mnt/workstation` Read Root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogWorkstationStatus {
    pub active: bool,
    pub mount_path: String,
    pub access: String,
}

/// Logical metadata for one discovered Workstation repository under `/mnt/workstation`.
///
/// Contains strictly logical catalog identifiers and `alan9` namespace paths (never raw Host paths).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogRepositoryEntry {
    pub id: String,
    pub name: String,
    pub catalog_path: String,
    pub workstation_path: String,
    pub relative_path: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<String>,
}

/// Logical metadata for one mounted or supervised `aP` FileServer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogFileserverEntry {
    pub id: String,
    pub kind: String,
    pub mount_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub srv_path: Option<String>,
    pub access: String,
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

/// Logical status snapshot for one Service Manager Boot Unit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogBootUnitEntry {
    pub name: String,
    pub status: UnitStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u64>,
    pub degraded: bool,
}

/// Logical metadata for one installed Quartermaster package/service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogInstalledPackageEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facets: Vec<String>,
    pub ownership: PackageKind,
    pub state: PackageState,
    pub revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub risk_flags: Vec<PackageRiskFlag>,
}

/// Concise capability index entry projected into `/mnt/catalog/packages.json` (and `summary.json`)
/// for packages bound in `manuals` or `active` state (plus preinstalled packages) with zero
/// startup prompt schema bloat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogPackageCapabilityEntry {
    pub package_id: String,
    pub binding: RootBindingMode,
    /// Concise 1-line synopsis (never full manual body or MCP tool JSON schemas).
    pub synopsis: String,
    /// Projected read-only manual entrypoints (`/man/<pkg>/<manual_id>/<entry_file>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manuals: Vec<String>,
    /// Projected CLI command entrypoints when `binding == Active` (`/bin/<cmd>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<String>,
    /// Projected service mount entrypoints when `binding == Active` (`/mnt/<id>` or `/mnt/mcp/<id>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<String>,
    /// Registered LLM driver presets (`/mnt/llm/drivers/<protocol>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub llm_drivers: Vec<String>,
    /// Non-dismissible risk markers detected during materialization.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub risk_flags: Vec<PackageRiskFlag>,
}

/// Logical summary of one active Agent Process / Workstream in this boot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogWorkstreamEntry {
    pub pid: u64,
    pub agent_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub is_root: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_pid: Option<u64>,
    pub state: String,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mounts: Vec<String>,
}

/// Combined `/mnt/catalog/summary.json` document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogSummary {
    pub schema_version: u32,
    pub workstation_read_root: CatalogWorkstationStatus,
    pub repositories: Vec<CatalogRepositoryEntry>,
    pub fileservers: Vec<CatalogFileserverEntry>,
    pub boot_units: Vec<CatalogBootUnitEntry>,
    pub installed_packages: Vec<CatalogInstalledPackageEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<CatalogPackageCapabilityEntry>,
    pub workstreams: Vec<CatalogWorkstreamEntry>,
}

/// Document serialized at `/mnt/catalog/packages.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogPackagesDocument {
    pub schema_version: u32,
    pub packages: Vec<CatalogPackageCapabilityEntry>,
}

/// Document serialized at `/mnt/catalog/repos.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogReposDocument {
    pub schema_version: u32,
    pub workstation_read_root: CatalogWorkstationStatus,
    pub repositories: Vec<CatalogRepositoryEntry>,
}

/// Document serialized at `/mnt/catalog/fileservers.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogFileserversDocument {
    pub schema_version: u32,
    pub fileservers: Vec<CatalogFileserverEntry>,
}

/// Document serialized at `/mnt/catalog/services.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogServicesDocument {
    pub schema_version: u32,
    pub boot_units: Vec<CatalogBootUnitEntry>,
    pub installed_packages: Vec<CatalogInstalledPackageEntry>,
}

/// Document serialized at `/mnt/catalog/workstreams.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogWorkstreamsDocument {
    pub schema_version: u32,
    pub workstreams: Vec<CatalogWorkstreamEntry>,
}

/// Resolved logical target inside `Personal` Root's active Workstation Read Root.
///
/// Designed for Phase A PR A3 (`request_mount` JIT Read-Only Leases) to translate either
/// `/mnt/catalog/repos/<id>[/<subpath>]` or `/mnt/workstation/<rel>` into a validated relative
/// path under the active Workstation Read Root without ever exposing raw Host OS paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedWorkstationTarget {
    /// Canonical `/mnt/workstation` or `/mnt/workstation/<rel>` namespace path.
    pub workstation_path: String,
    /// Validated relative path components below `/mnt/workstation`.
    pub relative_path: Vec<String>,
    /// Logical repository ID when resolved through `/mnt/catalog/repos/<id>`.
    pub catalog_repo_id: Option<String>,
}

struct CachedRepos {
    generation: u32,
    captured_at: Instant,
    entries: Vec<CatalogRepositoryEntry>,
}

/// Read-only logical discovery service backing `/mnt/catalog`.
pub struct CatalogService {
    host_mount: Arc<HostMountService>,
    fileserver_manager: Arc<FileserverManager>,
    package_service: Arc<PackageService>,
    manager_state: Arc<tokio::sync::Mutex<ManagerState>>,
    system_namespace: LiveNamespace,
    local_entry: Weak<LocalEntryService>,
    agent_runtime: Weak<AgentRuntimeService>,
    repo_cache: Mutex<Option<CachedRepos>>,
    transport: OnceLock<InProcessTransport>,
}

impl std::fmt::Debug for CatalogService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CatalogService")
            .finish_non_exhaustive()
    }
}

impl CatalogService {
    pub(crate) fn new(
        host_mount: Arc<HostMountService>,
        fileserver_manager: Arc<FileserverManager>,
        package_service: Arc<PackageService>,
        manager_state: Arc<tokio::sync::Mutex<ManagerState>>,
        system_namespace: LiveNamespace,
        local_entry: Weak<LocalEntryService>,
        agent_runtime: Weak<AgentRuntimeService>,
    ) -> Arc<Self> {
        Arc::new(Self {
            host_mount,
            fileserver_manager,
            package_service,
            manager_state,
            system_namespace,
            local_entry,
            agent_runtime,
            repo_cache: Mutex::new(None),
            transport: OnceLock::new(),
        })
    }

    /// Return a read-only `FileServer` handle serving `/mnt/catalog`.
    pub fn file_server(self: &Arc<Self>) -> Arc<dyn FileServer> {
        Arc::new(fs::CatalogFs::new(Arc::clone(self)))
    }

    /// Return the canonical shared read-only `InProcessTransport` for mounting `/mnt/catalog`.
    pub(crate) fn mount_transport(self: &Arc<Self>) -> InProcessTransport {
        self.transport
            .get_or_init(|| InProcessTransport::new(self.file_server()))
            .clone()
    }

    /// Verify that a child namespace's `/mnt/catalog` mount is read-only and backed by this service.
    pub(crate) fn owns_mount(&self, mount: &Resolved) -> bool {
        mount.access == Access::ReadOnly
            && self
                .transport
                .get()
                .is_some_and(|transport| mount.is_backed_by(transport))
    }

    /// Collect the full logical `/mnt/catalog/summary.json` snapshot.
    pub async fn snapshot(&self) -> CatalogSummary {
        let (workstation_read_root, repositories) = self.repositories().await;
        let fileservers = self.fileservers().await;
        let (boot_units, installed_packages) = self.services().await;
        let packages = self.packages().await;
        let workstreams = self.workstreams().await;
        CatalogSummary {
            schema_version: SCHEMA_VERSION,
            workstation_read_root,
            repositories,
            fileservers,
            boot_units,
            installed_packages,
            packages,
            workstreams,
        }
    }

    /// Collect logical Workstation Read Root status and discovered repositories.
    pub async fn repositories(&self) -> (CatalogWorkstationStatus, Vec<CatalogRepositoryEntry>) {
        // Serialize only discovery. A second reader reuses the completed scan
        // after checking its grant against the current generation.
        let mut cache = self.repo_cache.lock().await;
        let Some((_, export)) = self.host_mount.active_workstation_export() else {
            *cache = None;
            return (inactive_workstation_status(), Vec::new());
        };

        let generation = self.host_mount.generation();
        if let Some(cached) = cache.as_ref()
            && cached.generation == generation
            && cached.captured_at.elapsed() < REPO_CACHE_TTL
        {
            return (active_workstation_status(), cached.entries.clone());
        }

        let export_for_scan = Arc::clone(&export);
        let hints = tokio::task::spawn_blocking(move || {
            export_for_scan.discover_workstation_repositories()
        })
        .await;

        // Re-check active status after blocking discovery in case the grant was revoked mid-scan.
        let Some((_, live_export)) = self.host_mount.active_workstation_export() else {
            *cache = None;
            return (inactive_workstation_status(), Vec::new());
        };
        let Ok(hints) = hints else {
            return (active_workstation_status(), Vec::new());
        };
        if !Arc::ptr_eq(&export, &live_export) || generation != self.host_mount.generation() {
            *cache = None;
            return (active_workstation_status(), Vec::new());
        }
        let entries = build_repository_entries(hints, |rel| {
            !live_export.is_layer1_excluded(rel) && !is_workstation_rel_layer1(rel)
        });
        *cache = Some(CachedRepos {
            generation,
            captured_at: Instant::now(),
            entries: entries.clone(),
        });
        (active_workstation_status(), entries)
    }

    /// Look up one logical Workstation repository entry by catalog ID.
    pub async fn repository(&self, id: &str) -> Option<CatalogRepositoryEntry> {
        let (_, repos) = self.repositories().await;
        repos.into_iter().find(|entry| entry.id == id)
    }

    /// Collect logical metadata for all mounted system, external, and supervised FileServers.
    pub async fn fileservers(&self) -> Vec<CatalogFileserverEntry> {
        let mut by_mount: BTreeMap<String, CatalogFileserverEntry> = BTreeMap::new();

        for status in self.fileserver_manager.list().await {
            by_mount.insert(
                status.mount_path.clone(),
                CatalogFileserverEntry {
                    id: status.service_id,
                    kind: "fileserver_package".to_string(),
                    mount_path: status.mount_path,
                    srv_path: Some(status.srv_path),
                    access: access_label(status.mount_access).to_string(),
                    running: status.running,
                    package_id: Some(status.package_id),
                    revision: Some(status.revision),
                },
            );
        }

        let mut ns_mounts = self.system_namespace.snapshot().describe();
        if let Some(local_entry) = self.local_entry.upgrade() {
            ns_mounts.extend(local_entry.login_namespace().snapshot().describe());
        }

        for (mount_path, access) in ns_mounts {
            let Some(suffix) = mount_path.strip_prefix("/mnt/") else {
                continue;
            };
            let is_mcp_mount = suffix
                .strip_prefix("mcp/")
                .is_some_and(|rest| !rest.is_empty() && !rest.contains('/'));
            // Skip nested sub-binds such as `/mnt/llm/default`; keep top-level FileServer roots
            // and `/mnt/mcp/<id>` mcp2fs mounts.
            if suffix.is_empty() || (suffix.contains('/') && !is_mcp_mount) {
                continue;
            }
            if by_mount.contains_key(&mount_path) {
                continue;
            }
            let (id, kind) = if let Some(mcp_id) = suffix.strip_prefix("mcp/") {
                (mcp_id.to_string(), "mcp2fs")
            } else if RESERVED_MNT_ROOTS.contains(&suffix) {
                (suffix.to_string(), "system")
            } else {
                (suffix.to_string(), "mounted")
            };
            by_mount.insert(
                mount_path.clone(),
                CatalogFileserverEntry {
                    id,
                    kind: kind.to_string(),
                    mount_path,
                    srv_path: None,
                    access: access_label(access).to_string(),
                    running: true,
                    package_id: None,
                    revision: None,
                },
            );
        }

        by_mount.into_values().collect()
    }

    /// Collect logical metadata for supervised Boot Units and installed Quartermaster packages.
    pub async fn services(&self) -> (Vec<CatalogBootUnitEntry>, Vec<CatalogInstalledPackageEntry>) {
        let boot_units = {
            let state = self.manager_state.lock().await;
            state
                .unit_snapshots()
                .into_iter()
                .map(|unit| CatalogBootUnitEntry {
                    name: unit.name,
                    status: unit.status,
                    pid: unit.pid,
                    degraded: unit.degraded,
                })
                .collect()
        };

        let packages = Arc::clone(&self.package_service);
        let catalog = tokio::task::spawn_blocking(move || packages.catalog())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();

        let installed_packages = catalog
            .packages
            .into_values()
            .map(|record| {
                let first_svc = record.facets.services.first();
                let service_id = first_svc.map(|svc| svc.id.clone());
                let mount_path = first_svc.map(|svc| svc.mount_path());
                CatalogInstalledPackageEntry {
                    id: record.id,
                    facets: record.facets.facet_tags(),
                    ownership: record.kind,
                    state: record.state,
                    revision: record.revision,
                    service_id,
                    mount_path,
                    risk_flags: record.risk_flags,
                }
            })
            .collect();

        (boot_units, installed_packages)
    }

    /// Collect concise capability index entries for enabled (`Manuals`/`Active`) and preinstalled
    /// packages projected into `/mnt/catalog/packages.json` (1-line synopsis + `/man`, `/bin`, `/mnt`).
    pub async fn packages(&self) -> Vec<CatalogPackageCapabilityEntry> {
        let packages = Arc::clone(&self.package_service);
        let (catalog, bindings) = tokio::task::spawn_blocking(move || {
            let catalog = packages.catalog().unwrap_or_default();
            let bindings = packages
                .list_root_bindings()
                .unwrap_or_default()
                .into_iter()
                .map(|b| (b.package_id.clone(), b))
                .collect::<BTreeMap<_, _>>();
            (catalog, bindings)
        })
        .await
        .unwrap_or_default();

        let mut out = Vec::new();
        for record in catalog.packages.values() {
            if record.state != PackageState::Installed {
                continue;
            }
            let effective_mode = match bindings.get(&record.id) {
                Some(binding) => binding.mode,
                None if record.kind == PackageKind::Preinstalled
                    && record.facets.has_manuals()
                    && !record.facets.has_runtime_capabilities() =>
                {
                    RootBindingMode::Manuals
                }
                None => RootBindingMode::Catalog,
            };
            if effective_mode == RootBindingMode::Catalog {
                continue;
            }
            let manuals = record
                .facets
                .manuals
                .iter()
                .map(|m| format!("/man/{}/{}/{}", record.id, m.skill_id, m.entry_file))
                .collect();
            let (commands, services, llm_drivers) = if effective_mode == RootBindingMode::Active {
                (
                    record
                        .facets
                        .commands
                        .iter()
                        .map(|c| format!("/bin/{}", c.name))
                        .collect(),
                    record
                        .facets
                        .services
                        .iter()
                        .map(|s| s.mount_path())
                        .collect(),
                    record
                        .facets
                        .llm_drivers
                        .iter()
                        .map(|d| format!("/mnt/llm/drivers/{}", d.protocol))
                        .collect(),
                )
            } else {
                (Vec::new(), Vec::new(), Vec::new())
            };
            out.push(CatalogPackageCapabilityEntry {
                package_id: record.id.clone(),
                binding: effective_mode,
                synopsis: record.synopsis(),
                manuals,
                commands,
                services,
                llm_drivers,
                risk_flags: record.risk_flags.clone(),
            });
        }
        out
    }

    /// Collect logical summaries of active Agent Processes and Workstreams (zero raw Host paths).
    pub async fn workstreams(&self) -> Vec<CatalogWorkstreamEntry> {
        let Some(runtime) = self.agent_runtime.upgrade() else {
            return Vec::new();
        };
        let active_root_pid = runtime.active_root_pid();
        let mut entries: BTreeMap<u64, CatalogWorkstreamEntry> = BTreeMap::new();

        for row in runtime.metrics.workstream_snapshots() {
            if !row.active {
                continue;
            }
            let is_root = active_root_pid == Some(row.pid);
            let name = row.name.or_else(|| is_root.then(|| "root".to_string()));
            let mounts = self.host_mount.active_mounts_for_process(Pid::new(row.pid));
            entries.insert(
                row.pid,
                CatalogWorkstreamEntry {
                    pid: row.pid,
                    agent_path: format!("/agent/{}", row.pid),
                    name,
                    is_root,
                    parent_pid: row.parent_pid,
                    state: row.state,
                    active: true,
                    mounts,
                },
            );
        }

        // Ensure primary Root appears even before metrics settle if registered.
        if let Some(root_pid) = active_root_pid
            && !entries.contains_key(&root_pid)
        {
            entries.insert(
                root_pid,
                CatalogWorkstreamEntry {
                    pid: root_pid,
                    agent_path: format!("/agent/{root_pid}"),
                    name: Some("root".to_string()),
                    is_root: true,
                    parent_pid: None,
                    state: "idle".to_string(),
                    active: true,
                    mounts: self
                        .host_mount
                        .active_mounts_for_process(Pid::new(root_pid)),
                },
            );
        }

        entries.into_values().collect()
    }

    /// Resolve a logical `/mnt/catalog/repos/<id>[/<subpath>]` or `/mnt/workstation[/<rel>]`
    /// namespace target to a validated relative path inside `Personal` Root's active Workstation
    /// Read Root.
    ///
    /// Returns:
    /// - `Err(ErrorCode::BadRequest)` when `namespace_path` is not normalized (`.`, `..`, empty
    ///   segments, trailing whitespace, or control characters).
    /// - `Err(ErrorCode::NoAccess)` when the target hits a Layer 1 Secret Guard exclusion.
    /// - `Ok(None)` when Workstation Read Root is inactive, the path is outside `/mnt/catalog/repos`
    ///   and `/mnt/workstation`, or the logical repository ID is unknown.
    /// - `Ok(Some(target))` for a valid logical target ready for JIT Read-Only Lease projection.
    pub async fn resolve_workstation_target(
        &self,
        namespace_path: &str,
    ) -> std::result::Result<Option<ResolvedWorkstationTarget>, ErrorCode> {
        if namespace_path != namespace_path.trim() || namespace_path.contains(['\0', '\n', '\r']) {
            return Err(ErrorCode::BadRequest);
        }

        if let Some(suffix) = namespace_path.strip_prefix("/mnt/catalog/repos/") {
            let parts = parse_normalized_segments(suffix)?;
            let Some((repo_id, extra)) = parts.split_first() else {
                return Err(ErrorCode::BadRequest);
            };
            let Some((_, export)) = self.host_mount.active_workstation_export() else {
                return Ok(None);
            };
            let Some(repo) = self.repository(repo_id).await else {
                return Ok(None);
            };
            let mut full_rel = repo.relative_path;
            full_rel.extend(extra.iter().cloned());
            if export.is_layer1_excluded(&full_rel) || is_workstation_rel_layer1(&full_rel) {
                return Err(ErrorCode::NoAccess);
            }
            return Ok(Some(ResolvedWorkstationTarget {
                workstation_path: format_workstation_path(&full_rel),
                relative_path: full_rel,
                catalog_repo_id: Some(repo.id),
            }));
        }

        if namespace_path == WORKSTATION_MOUNT_PATH {
            if self.host_mount.active_workstation_export().is_none() {
                return Ok(None);
            }
            return Ok(Some(ResolvedWorkstationTarget {
                workstation_path: WORKSTATION_MOUNT_PATH.to_string(),
                relative_path: Vec::new(),
                catalog_repo_id: None,
            }));
        }

        if let Some(suffix) = namespace_path.strip_prefix("/mnt/workstation/") {
            let rel = parse_normalized_segments(suffix)?;
            if is_workstation_rel_layer1(&rel) {
                return Err(ErrorCode::NoAccess);
            }
            let Some((_, export)) = self.host_mount.active_workstation_export() else {
                return Ok(None);
            };
            if export.is_layer1_excluded(&rel) {
                return Err(ErrorCode::NoAccess);
            }
            return Ok(Some(ResolvedWorkstationTarget {
                workstation_path: format_workstation_path(&rel),
                relative_path: rel,
                catalog_repo_id: None,
            }));
        }

        Ok(None)
    }
}

fn active_workstation_status() -> CatalogWorkstationStatus {
    CatalogWorkstationStatus {
        active: true,
        mount_path: WORKSTATION_MOUNT_PATH.to_string(),
        access: "read_only".to_string(),
    }
}

fn inactive_workstation_status() -> CatalogWorkstationStatus {
    CatalogWorkstationStatus {
        active: false,
        mount_path: WORKSTATION_MOUNT_PATH.to_string(),
        access: "read_only".to_string(),
    }
}

fn access_label(access: Access) -> &'static str {
    match access {
        Access::ReadOnly => "read_only",
        Access::ReadWrite => "read_write",
    }
}

fn parse_normalized_segments(raw: &str) -> std::result::Result<Vec<String>, ErrorCode> {
    if raw.is_empty() {
        return Err(ErrorCode::BadRequest);
    }
    let mut parts = Vec::new();
    for segment in raw.split('/') {
        if !is_valid_relative_segment(segment) {
            return Err(ErrorCode::BadRequest);
        }
        parts.push(segment.to_string());
    }
    Ok(parts)
}

fn is_valid_relative_segment(segment: &str) -> bool {
    !segment.is_empty()
        && !matches!(segment, "." | "..")
        && !segment.contains(['/', '\\', '\0', '\n', '\r'])
}

fn is_workstation_rel_layer1(rel: &[String]) -> bool {
    if rel.is_empty() {
        return false;
    }
    let components: Vec<&str> = rel.iter().map(String::as_str).collect();
    is_unambiguous_layer1_relative_components(&components)
}

fn format_workstation_path(rel: &[String]) -> String {
    if rel.is_empty() {
        WORKSTATION_MOUNT_PATH.to_string()
    } else {
        format!("{WORKSTATION_MOUNT_PATH}/{}", rel.join("/"))
    }
}

fn build_repository_entries(
    hints: Vec<CatalogWorkstationRepoHint>,
    mut is_allowed: impl FnMut(&[String]) -> bool,
) -> Vec<CatalogRepositoryEntry> {
    let mut sanitized = Vec::new();
    let mut seen_paths = BTreeSet::new();
    for hint in hints {
        if sanitized.len() >= MAX_CATALOG_REPOS {
            break;
        }
        if !hint
            .relative_path
            .iter()
            .all(|seg| is_valid_relative_segment(seg))
        {
            continue;
        }
        if !is_allowed(&hint.relative_path) {
            continue;
        }
        if !seen_paths.insert(hint.relative_path.clone()) {
            continue;
        }
        let mut markers: Vec<String> = hint
            .markers
            .into_iter()
            .map(|m| m.trim().to_ascii_lowercase())
            .filter(|m| !m.is_empty() && m.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
            .collect();
        markers.sort();
        markers.dedup();
        sanitized.push((hint.relative_path, markers));
    }

    // Detect base-slug collisions so every logical ID stays deterministic and unique.
    let mut slug_counts: BTreeMap<String, usize> = BTreeMap::new();
    for (rel, _) in &sanitized {
        let base = logical_repo_slug(rel);
        *slug_counts.entry(base).or_default() += 1;
    }

    let mut entries = Vec::with_capacity(sanitized.len());
    for (rel, markers) in sanitized {
        let base = logical_repo_slug(&rel);
        let id = if slug_counts.get(&base).copied().unwrap_or(0) > 1 {
            let suffix = short_path_hash(&rel);
            format!("{base}-{suffix}")
        } else {
            base
        };
        let name = rel
            .last()
            .cloned()
            .unwrap_or_else(|| "workstation".to_string());
        let workstation_path = format_workstation_path(&rel);
        let catalog_path = format!("{MOUNT_PATH}/repos/{id}");
        entries.push(CatalogRepositoryEntry {
            id,
            name,
            catalog_path,
            workstation_path,
            relative_path: rel,
            markers,
        });
    }
    entries.sort_by(|left, right| left.id.cmp(&right.id));
    entries
}

fn logical_repo_slug(rel: &[String]) -> String {
    if rel.is_empty() {
        return "workstation".to_string();
    }
    let joined = rel.join("-");
    let mut slug = String::with_capacity(joined.len().min(64));
    let mut prev_dash = false;
    for ch in joined.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 52 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        format!("repo-{}", short_path_hash(rel))
    } else {
        trimmed.to_string()
    }
}

fn short_path_hash(rel: &[String]) -> String {
    let mut hasher = Sha256::new();
    for segment in rel {
        hasher.update(segment.as_bytes());
        hasher.update([0u8]);
    }
    let digest = hasher.finalize();
    hex::encode(&digest[..4])
}
