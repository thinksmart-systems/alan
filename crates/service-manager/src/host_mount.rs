use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicU32, Ordering},
};
use std::{
    any::Any,
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use alan_agent_engine::SpawnHostMount;
use alan_agent_engine::tools::ToolExecutionAdapter;
#[cfg(test)]
use alan_agent_engine::tools::ToolExecutionAuthority;
use alan_ap::{ErrorCode, FileServer, InProcessTransport};
use alan_kernel::{Access, LiveNamespace, Pid};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

mod authority;
mod delegation;
mod file_server;
mod guest;
mod jit_lease;
mod secret_guard;
mod workstation;

pub use authority::{PackageScriptProjection, UnavailableHostMountExportAdapter};
pub use guest::{GuestProjection, GuestProjectionGuard};
pub use jit_lease::{JIT_RO_LEASE_PROVENANCE, ProcessLaunchOrigin};
pub use secret_guard::SecretReadOverrideRequest;
pub(crate) use secret_guard::is_unambiguous_layer1_relative_components;
pub use workstation::{
    CatalogWorkstationRepoHint, WORKSTATION_GRANT_ID, WORKSTATION_GRANT_LABEL,
    WORKSTATION_GRANT_PROVENANCE, WORKSTATION_MOUNT_PATH,
};

use crate::runtime::embed_mounts::RESERVED_MOUNT_NAMESPACE_ROOTS;
use file_server::{HostMountEventStreams, HostMountFs};
use jit_lease::ProcessEntry;
use secret_guard::{
    SecretReadOverrideTarget, classify_request_secret_guard, concise_terminal_reason,
    namespace_paths_strictly_overlap, validate_child_or_direct_mount_namespace_path,
    validate_request,
};
use workstation::audit;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostMountAccess {
    ReadOnly,
    ReadWrite,
}

impl HostMountAccess {
    fn kernel(self) -> Access {
        match self {
            Self::ReadOnly => Access::ReadOnly,
            Self::ReadWrite => Access::ReadWrite,
        }
    }
}

/// Opaque Host-side export returned after native authorization.
///
/// The Service Manager can mount the file tree and ask the adapter to project
/// native Tool authority, but it never receives or stores the raw Host path.
pub trait HostMountExport: std::fmt::Debug + Send + Sync {
    fn file_tree(&self) -> InProcessTransport;
    /// Return a Process-scoped transport for `pid` so fids and single-use Layer 2
    /// secret read permits remain isolated to the authorized Process.
    fn file_tree_for_process(&self, _pid: u64) -> InProcessTransport {
        self.file_tree()
    }
    /// Invalidate all exported fids and discard buffered writes before returning.
    fn revoke(&self);
    fn as_any(&self) -> &dyn Any;
    /// Whether `relative_path` falls under a Layer 1 structural exclusion on this export.
    fn is_layer1_excluded(&self, _relative_path: &[String]) -> bool {
        false
    }
    /// Whether `relative_path` is redacted under Layer 2 filename-pattern rules.
    fn is_layer2_redacted(&self, _relative_path: &[String]) -> bool {
        false
    }
    /// Grant one bounded, non-persistent single-use read override for one Layer 2 file
    /// bound strictly to `pid`.
    fn grant_single_use_secret_read(
        &self,
        _pid: u64,
        _relative_path: &[String],
    ) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    /// Revoke an unconsumed single-use Layer 2 secret read permit for `pid` on rollback.
    fn revoke_single_use_secret_read(&self, _pid: u64, _relative_path: &[String]) {}
    /// Discover logical Workstation repositories beneath this export without exposing raw Host paths.
    fn discover_workstation_repositories(&self) -> Vec<CatalogWorkstationRepoHint> {
        Vec::new()
    }
    /// Whether this export represents the default `$HOME` Workstation Read Root
    /// (as opposed to an explicitly narrowed directory).
    fn is_default_home_workstation_root(&self) -> bool {
        false
    }
    /// Derive a strictly read-only, Secret-Guard-enforced subtree export for `relative_path`
    /// inside an active Workstation Read Root without exposing raw Host OS paths.
    fn derive_workstation_read_only_subtree(
        &self,
        _namespace_path: &str,
        _relative_path: &[String],
    ) -> std::result::Result<Arc<dyn HostMountExport>, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
}

/// One service-owned projection passed opaquely back to its Host adapter.
#[derive(Clone)]
pub struct HostMountToolProjection {
    pub namespace_path: PathBuf,
    pub access: HostMountAccess,
    export: Arc<dyn HostMountExport>,
}

impl std::fmt::Debug for HostMountToolProjection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostMountToolProjection")
            .field("namespace_path", &self.namespace_path)
            .field("access", &self.access)
            .finish_non_exhaustive()
    }
}

impl HostMountToolProjection {
    pub fn export(&self) -> &Arc<dyn HostMountExport> {
        &self.export
    }
}

/// Host boundary that turns service-owned opaque exports into Tool Process authority.
pub trait HostMountExportAdapter: std::fmt::Debug + Send + Sync {
    fn tool_execution_adapter(
        &self,
        projections: &[HostMountToolProjection],
        requested_namespace_cwd: &Path,
    ) -> Result<Arc<dyn ToolExecutionAdapter>>;
    fn tool_execution_adapter_with_package_scripts(
        &self,
        projections: &[HostMountToolProjection],
        _package_scripts: &[PackageScriptProjection],
        requested_namespace_cwd: &Path,
    ) -> Result<Arc<dyn ToolExecutionAdapter>> {
        self.tool_execution_adapter(projections, requested_namespace_cwd)
    }
    /// Verify whether projecting `candidate` alongside `existing` is valid for native Tool
    /// sandbox construction without overlapping incompatible native backing roots.
    fn validate_additional_projection(
        &self,
        _existing: &[HostMountToolProjection],
        _candidate: &HostMountToolProjection,
    ) -> Result<()> {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostMountRequest {
    pub id: String,
    pub label: String,
    pub namespace_path: String,
    pub access: HostMountAccess,
    pub reason: String,
    pub requesting_pid: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HostMountRequestDocument {
    namespace_path: String,
    access: HostMountAccess,
    reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostMountStatus {
    Pending,
    Approved,
    Rejected,
    Cancelled,
    Failed,
}

impl HostMountStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    fn is_terminal(self) -> bool {
        !matches!(self, Self::Pending)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostMountGrantRecord {
    pub id: String,
    pub label: String,
    pub namespace_path: String,
    pub access: HostMountAccess,
    pub provenance: String,
    pub active: bool,
    /// Owning Workstream PID for lifecycle-bound grants (such as JIT Read-Only Leases).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_pid: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
struct AuditRecord {
    action: String,
    grant_id: String,
    actor: String,
    timestamp_ms: u128,
    affected_processes: Vec<u64>,
}

struct Projection {
    pid: Pid,
    namespace: LiveNamespace,
    namespace_path: String,
    access: HostMountAccess,
}

struct Grant {
    // Opaque identity for this approval only. Request IDs and mount names can repeat.
    history_id: uuid::Uuid,
    public: HostMountGrantRecord,
    owner: Pid,
    lifecycle_bound_pid: Option<Pid>,
    derived_from_grant: Option<String>,
    export: Arc<dyn HostMountExport>,
    projections: Vec<Projection>,
    git_push_scopes: Vec<alan_agent_engine::GitPushDelegationScope>,
}

struct RequestState {
    request: HostMountRequest,
    status: HostMountStatus,
    decision_in_progress: bool,
    grant: Option<String>,
    error: Option<String>,
    secret_override: Option<SecretReadOverrideTarget>,
}

#[derive(Clone)]
pub(super) struct HostMountRequestSnapshot {
    pub(super) request: HostMountRequest,
    pub(super) status: HostMountStatus,
    pub(super) grant: Option<String>,
    pub(super) error: Option<String>,
}

#[derive(Default)]
struct State {
    requests: BTreeMap<String, RequestState>,
    grants: BTreeMap<String, Grant>,
    processes: BTreeMap<Pid, ProcessEntry>,
    package_scripts: BTreeMap<Pid, Vec<PackageScriptProjection>>,
    audit: Vec<AuditRecord>,
    next_id: u64,
}

/// Alan OS-visible Host Mount authority. Raw Host paths remain private here.
pub struct HostMountService {
    adapter: Arc<dyn HostMountExportAdapter>,
    catalog: OnceLock<Weak<crate::CatalogService>>,
    state: Mutex<State>,
    generation: AtomicU32,
    request_events: HostMountEventStreams,
    events: HostMountEventStreams,
}

impl std::fmt::Debug for HostMountService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("HostMountService")
    }
}

impl HostMountService {
    pub fn new(adapter: Arc<dyn HostMountExportAdapter>) -> Arc<Self> {
        Arc::new(Self {
            adapter,
            catalog: OnceLock::new(),
            state: Mutex::new(State::default()),
            generation: AtomicU32::new(0),
            request_events: HostMountEventStreams::new(),
            events: HostMountEventStreams::new(),
        })
    }

    pub fn unavailable() -> Arc<Self> {
        Self::new(Arc::new(UnavailableHostMountExportAdapter))
    }

    pub fn file_server(self: &Arc<Self>) -> Arc<dyn FileServer> {
        Arc::new(HostMountFs::new(self.clone(), None))
    }

    /// Return the Process-scoped request view mounted into one Agent Process.
    pub fn file_server_for_process(self: &Arc<Self>, pid: u64) -> Arc<dyn FileServer> {
        Arc::new(HostMountFs::new(self.clone(), Some(pid)))
    }

    pub fn register_process(&self, pid: Pid, namespace: LiveNamespace) {
        self.register_process_with_origin(pid, namespace, ProcessLaunchOrigin::UserInitiated);
    }

    #[cfg(test)]
    pub(crate) fn process_namespace(&self, pid: Pid) -> Option<LiveNamespace> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .processes
            .get(&pid)
            .map(|entry| entry.namespace.clone())
    }

    /// Register a child Process and project only handles explicitly delegated by its parent.
    pub fn register_child_process(
        &self,
        parent_pid: Pid,
        pid: Pid,
        namespace: LiveNamespace,
        requested: &[SpawnHostMount],
    ) -> Result<()> {
        self.register_child_process_with_origin(
            parent_pid,
            pid,
            namespace,
            requested,
            ProcessLaunchOrigin::UserInitiated,
        )
    }

    pub fn unregister_process(&self, pid: Pid) {
        self.revoke_lifecycle_bound_on_exit(pid);
    }

    pub fn pending_request(&self, request_id: &str) -> Option<HostMountRequest> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .requests
            .get(request_id)
            .filter(|request| {
                request.status == HostMountStatus::Pending && !request.decision_in_progress
            })
            .map(|request| request.request.clone())
    }

    /// Create a Host-local project request owned by the active Root Agent.
    ///
    /// The native Host adapter supplies and exports the selected directory;
    /// this service keeps only the logical mount request and grant authority.
    pub fn request_project_mount(
        &self,
        requesting_pid: Pid,
        access: HostMountAccess,
    ) -> Result<String> {
        anyhow::ensure!(
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .processes
                .contains_key(&requesting_pid),
            "Root Agent Process is not active"
        );
        let id = self.allocate_request_id();
        let request = HostMountRequest {
            id: id.clone(),
            label: "Project".to_string(),
            namespace_path: format!("/mnt/project-{id}"),
            access,
            reason: "User selected a project directory".to_string(),
            requesting_pid: requesting_pid.as_u64(),
        };
        self.enqueue(request)?;
        Ok(id)
    }

    pub fn approve_export(
        &self,
        request_id: &str,
        export: Arc<dyn HostMountExport>,
        provenance: impl Into<String>,
        actor: impl Into<String>,
    ) -> Result<HostMountGrantRecord> {
        let actor = actor.into();
        let request = self.claim_pending_request(request_id)?;
        let record = HostMountGrantRecord {
            id: request.id.clone(),
            label: request.label.clone(),
            namespace_path: request.namespace_path.clone(),
            access: request.access,
            provenance: provenance.into(),
            active: true,
            owner_pid: None,
        };
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.grants.insert(
            record.id.clone(),
            Grant {
                history_id: uuid::Uuid::new_v4(),
                public: record.clone(),
                owner: Pid::new(request.requesting_pid),
                lifecycle_bound_pid: None,
                derived_from_grant: None,
                export,
                projections: Vec::new(),
                git_push_scopes: Vec::new(),
            },
        );
        drop(state);
        if let Err(error) = self.project(&record.id, request.requesting_pid) {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.grants.remove(&record.id);
            if let Some(request) = state.requests.get_mut(&record.id) {
                request.status = HostMountStatus::Failed;
                request.error = Some("Host Mount namespace projection failed".to_string());
            }
            audit(
                &mut state,
                "approval_failed",
                &record.id,
                "service-manager".to_string(),
                Vec::new(),
            );
            drop(state);
            self.bump_generation();
            self.append_request_event(
                &record.id,
                HostMountStatus::Failed,
                None,
                Some("Host Mount namespace projection failed"),
            );
            return Err(error);
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let request_state = state
            .requests
            .get_mut(&record.id)
            .context("approved request missing")?;
        request_state.status = HostMountStatus::Approved;
        request_state.grant = Some(record.id.clone());
        audit(&mut state, "approve", &record.id, actor, Vec::new());
        drop(state);
        self.bump_generation();
        self.append_request_event(
            &record.id,
            HostMountStatus::Approved,
            Some(&record.id),
            None,
        );
        Ok(record)
    }

    fn claim_pending_request(&self, request_id: &str) -> Result<HostMountRequest> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let request = state
            .requests
            .get_mut(request_id)
            .with_context(|| format!("unknown Host Mount request `{request_id}`"))?;
        ensure!(
            request.status == HostMountStatus::Pending && !request.decision_in_progress,
            "Host Mount request `{request_id}` is already settled or being settled"
        );
        ensure!(
            request.secret_override.is_none(),
            "single-use Layer 2 secret read override `{request_id}` cannot be approved as a Host Mount grant"
        );
        request.decision_in_progress = true;
        Ok(request.request.clone())
    }

    pub fn reject_request(
        &self,
        request_id: &str,
        reason: impl Into<String>,
        actor: impl Into<String>,
    ) -> Result<()> {
        self.set_terminal_request(
            request_id,
            HostMountStatus::Rejected,
            reason.into(),
            actor.into(),
        )
    }

    pub fn cancel_request(
        &self,
        request_id: &str,
        reason: impl Into<String>,
        actor: impl Into<String>,
    ) -> Result<()> {
        self.set_terminal_request(
            request_id,
            HostMountStatus::Cancelled,
            reason.into(),
            actor.into(),
        )
    }

    pub fn fail_request(
        &self,
        request_id: &str,
        reason: impl Into<String>,
        actor: impl Into<String>,
    ) -> Result<()> {
        self.set_terminal_request(
            request_id,
            HostMountStatus::Failed,
            reason.into(),
            actor.into(),
        )
    }

    fn set_terminal_request(
        &self,
        request_id: &str,
        status: HostMountStatus,
        reason: String,
        actor: String,
    ) -> Result<()> {
        ensure!(status.is_terminal(), "terminal request status is required");
        let reason = concise_terminal_reason(&reason);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let request = state
            .requests
            .get_mut(request_id)
            .with_context(|| format!("unknown Host Mount request `{request_id}`"))?;
        ensure!(
            request.status == HostMountStatus::Pending && !request.decision_in_progress,
            "Host Mount request `{request_id}` is already settled or being settled"
        );
        request.decision_in_progress = true;
        request.status = status;
        request.error = Some(reason.clone());
        audit(&mut state, status.as_str(), request_id, actor, Vec::new());
        drop(state);
        self.bump_generation();
        self.append_request_event(request_id, status, None, Some(&reason));
        Ok(())
    }

    pub fn project(&self, grant_id: &str, pid: u64) -> Result<()> {
        let pid = Pid::new(pid);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let namespace = state
            .processes
            .get(&pid)
            .map(|entry| entry.namespace.clone())
            .with_context(|| format!("unknown Process {pid:?}"))?;
        let (namespace_path, access, export) = {
            let grant = state
                .grants
                .get(grant_id)
                .with_context(|| format!("unknown Host Mount grant `{grant_id}`"))?;
            ensure!(grant.public.active, "Host Mount grant is revoked");
            ensure!(
                grant.owner == pid,
                "Host Mount grant belongs to another Process"
            );
            (
                grant.public.namespace_path.clone(),
                grant.public.access,
                grant.export.clone(),
            )
        };
        ensure!(
            !state.grants.iter().any(|(id, existing)| {
                id != grant_id
                    && existing.public.active
                    && existing.projections.iter().any(|projection| {
                        projection.pid == pid
                            && namespace_paths_strictly_overlap(
                                &namespace_path,
                                &projection.namespace_path,
                            )
                    })
            }),
            "Host Mount namespace path overlaps an active Process projection"
        );
        let current = jit_lease::collect_existing_projections_for_pid(&state, pid, &namespace_path);
        let candidate = HostMountToolProjection {
            namespace_path: PathBuf::from(&namespace_path),
            access,
            export: Arc::clone(&export),
        };
        self.adapter
            .validate_additional_projection(&current, &candidate)?;
        let mut replaced_jit_lease = false;
        for (id, grant) in &mut state.grants {
            if id != grant_id {
                let had = grant.projections.iter().any(|projection| {
                    projection.pid == pid && projection.namespace_path == namespace_path
                });
                if had {
                    if grant.public.provenance == JIT_RO_LEASE_PROVENANCE {
                        replaced_jit_lease = true;
                    }
                    grant.projections.retain(|projection| {
                        projection.pid != pid || projection.namespace_path != namespace_path
                    });
                    if grant.lifecycle_bound_pid == Some(pid) && grant.projections.is_empty() {
                        grant.export.revoke();
                        grant.public.active = false;
                    }
                }
            }
        }
        let prev_gen = namespace.generation();
        namespace.replace_mount(
            &namespace_path,
            export.file_tree_for_process(pid.as_u64()),
            access.kernel(),
        );
        if replaced_jit_lease {
            let next_gen = namespace.generation();
            if let Some(entry) = state.processes.get_mut(&pid)
                && entry.pinned_guest_services == Some(prev_gen)
            {
                entry.pinned_guest_services = Some(next_gen);
            }
        }
        let grant = state
            .grants
            .get_mut(grant_id)
            .context("validated Host Mount grant missing")?;
        if grant
            .projections
            .iter()
            .any(|projection| projection.pid == pid)
        {
            return Ok(());
        }
        grant.projections.push(Projection {
            pid,
            namespace,
            namespace_path,
            access,
        });
        audit(
            &mut state,
            "project",
            grant_id,
            "service-manager".to_string(),
            vec![pid.as_u64()],
        );
        Ok(())
    }

    /// Revoke an existing grant; retries of an inactive grant have no further effects.
    pub fn revoke(&self, grant_id: &str, actor: impl Into<String>) -> Result<()> {
        let actor = actor.into();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let grant = state
            .grants
            .get_mut(grant_id)
            .with_context(|| format!("unknown Host Mount grant `{grant_id}`"))?;
        if !grant.public.active {
            return Ok(());
        }
        let is_jit_lease = grant.public.provenance == JIT_RO_LEASE_PROVENANCE;
        grant.export.revoke();
        grant.public.active = false;
        let projections = std::mem::take(&mut grant.projections);
        let mut affected = Vec::with_capacity(projections.len());
        let mut guest_pin_updates = Vec::new();
        for projection in projections {
            let prev_gen = projection.namespace.generation();
            projection.namespace.unmount(&projection.namespace_path);
            let next_gen = projection.namespace.generation();
            if is_jit_lease {
                guest_pin_updates.push((projection.pid, prev_gen, next_gen));
            }
            affected.push(projection.pid.as_u64());
        }
        for (pid, prev_gen, next_gen) in guest_pin_updates {
            if let Some(entry) = state.processes.get_mut(&pid)
                && entry.pinned_guest_services == Some(prev_gen)
            {
                entry.pinned_guest_services = Some(next_gen);
            }
        }
        audit(
            &mut state,
            "revoke",
            grant_id,
            actor.clone(),
            affected.clone(),
        );
        let derived_revoked = Self::collect_and_revoke_derived_grants(&mut state, grant_id, &actor);
        drop(state);
        self.bump_generation();
        self.append_service_event(
            serde_json::json!({
                "type": "grant_revoked",
                "grant_id": grant_id,
            }),
            &affected,
        );
        for (derived_id, derived_affected) in derived_revoked {
            self.append_service_event(
                serde_json::json!({
                    "type": "grant_revoked",
                    "grant_id": derived_id,
                    "reason": "parent_grant_revoked",
                }),
                &derived_affected,
            );
        }
        Ok(())
    }

    fn enqueue(&self, request: HostMountRequest) -> Result<String> {
        self.enqueue_with_code(request).map_err(|(_, err)| err)
    }

    fn enqueue_with_code(
        &self,
        request: HostMountRequest,
    ) -> std::result::Result<String, (ErrorCode, anyhow::Error)> {
        let mut request = request;
        validate_request(&request).map_err(|err| (ErrorCode::BadRequest, err))?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let secret_override = match classify_request_secret_guard(&state, &request) {
            Ok(target) => target,
            Err((code, err)) => {
                let audit_id = if request.id.is_empty() {
                    request.namespace_path.clone()
                } else {
                    request.id.clone()
                };
                audit(
                    &mut state,
                    "reject_secret_guard",
                    &audit_id,
                    "secret-guard".to_string(),
                    vec![request.requesting_pid],
                );
                return Err((code, err));
            }
        };
        if request.id.is_empty() {
            state.next_id += 1;
            request.id = format!("grant-{}", state.next_id);
        }
        if state.requests.contains_key(&request.id) || state.grants.contains_key(&request.id) {
            return Err((
                ErrorCode::BadRequest,
                anyhow::anyhow!("duplicate Host Mount id `{}`", request.id),
            ));
        }
        let id = request.id.clone();
        state.requests.insert(
            id.clone(),
            RequestState {
                request,
                status: HostMountStatus::Pending,
                decision_in_progress: false,
                grant: None,
                error: None,
                secret_override,
            },
        );
        audit(
            &mut state,
            "request",
            &id,
            "process".to_string(),
            Vec::new(),
        );
        drop(state);
        self.bump_generation();
        self.append_request_event(&id, HostMountStatus::Pending, None, None);
        Ok(id)
    }

    pub(super) fn allocate_request_id(&self) -> String {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.next_id += 1;
        format!("request-{}", state.next_id)
    }

    pub(crate) fn generation(&self) -> u32 {
        self.generation.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn has_request(&self, id: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .requests
            .contains_key(id)
    }

    pub(super) fn request_is_visible_to(&self, id: &str, pid: Option<u64>) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .requests
            .get(id)
            .is_some_and(|request| pid.is_none_or(|pid| request.request.requesting_pid == pid))
    }

    pub(super) fn request_ids_visible_to(&self, pid: Option<u64>) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .requests
            .iter()
            .filter(|(_, request)| pid.is_none_or(|pid| request.request.requesting_pid == pid))
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(super) fn request_snapshot(&self, id: &str) -> Option<HostMountRequestSnapshot> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .requests
            .get(id)
            .map(|request| HostMountRequestSnapshot {
                request: request.request.clone(),
                status: request.status,
                grant: request.grant.clone(),
                error: request.error.clone(),
            })
    }

    pub(super) fn grant_is_visible_to(&self, id: &str, pid: Option<u64>) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .grants
            .get(id)
            .is_some_and(|grant| {
                pid.is_none_or(|pid| {
                    grant.owner.as_u64() == pid
                        || grant
                            .projections
                            .iter()
                            .any(|projection| projection.pid.as_u64() == pid)
                })
            })
    }

    pub(super) fn grant_ids_visible_to(&self, pid: Option<u64>) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .grants
            .iter()
            .filter(|(_, grant)| {
                pid.is_none_or(|pid| {
                    grant.owner.as_u64() == pid
                        || grant
                            .projections
                            .iter()
                            .any(|projection| projection.pid.as_u64() == pid)
                })
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Only a live projection in the caller's namespace can scope its history.
    pub(crate) fn history_projection(&self, pid: u64, cwd: &Path) -> Option<(uuid::Uuid, String)> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.grants.values().find_map(|grant| {
            (grant.public.active
                && grant
                    .projections
                    .iter()
                    .any(|p| p.pid.as_u64() == pid && cwd.starts_with(&p.namespace_path)))
            .then(|| (grant.history_id, grant.public.label.clone()))
        })
    }

    /// Read current logical grant authority, including retained revoked grants.
    pub fn grant_record(&self, id: &str) -> Option<HostMountGrantRecord> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .grants
            .get(id)
            .map(|grant| grant.public.clone())
    }

    /// Return the opaque Host Mount export handle and logical grant metadata for an active grant.
    pub fn active_grant_export(
        &self,
        id: &str,
    ) -> Option<(HostMountGrantRecord, Arc<dyn HostMountExport>)> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let grant = state.grants.get(id)?;
        if !grant.public.active {
            return None;
        }
        Some((grant.public.clone(), grant.export.clone()))
    }

    /// Return `true` when `pid` currently holds an active projection for `grant_id`.
    pub fn process_holds_grant(&self, pid: Pid, grant_id: &str) -> bool {
        self.holds_projection(pid, grant_id, HostMountAccess::ReadOnly)
    }

    /// Check the process projection, which can be narrower than the grant itself.
    pub fn process_can_write_grant(&self, pid: Pid, grant_id: &str) -> bool {
        self.holds_projection(pid, grant_id, HostMountAccess::ReadWrite)
    }

    fn holds_projection(&self, pid: Pid, grant_id: &str, required: HostMountAccess) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.grants.get(grant_id).is_some_and(|grant| {
            grant.public.active
                && grant.projections.iter().any(|p| {
                    p.pid == pid && (required == HostMountAccess::ReadOnly || p.access == required)
                })
        })
    }

    fn request_events(&self, pid: Option<u64>) -> file_server::HostMountEventStream {
        self.request_events.stream(pid)
    }

    fn events(&self, pid: Option<u64>) -> file_server::HostMountEventStream {
        self.events.stream(pid)
    }

    fn bump_generation(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    fn append_request_event(
        &self,
        request_id: &str,
        status: HostMountStatus,
        grant: Option<&str>,
        error: Option<&str>,
    ) {
        let event = serde_json::json!({
            "type": "request_status",
            "request_id": request_id,
            "status": status,
            "grant": grant,
            "error": error,
        });
        let Ok(mut bytes) = serde_json::to_vec(&event) else {
            return;
        };
        bytes.push(b'\n');
        let Some(requesting_pid) = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .requests
            .get(request_id)
            .map(|entry| entry.request.requesting_pid)
        else {
            return;
        };
        self.request_events.append_for(requesting_pid, &bytes);
        self.events.append_for(requesting_pid, &bytes);
    }

    fn append_service_event(&self, event: serde_json::Value, affected_processes: &[u64]) {
        let Ok(mut bytes) = serde_json::to_vec(&event) else {
            return;
        };
        bytes.push(b'\n');
        self.events.append_for_many(affected_processes, &bytes);
    }
}

#[cfg(test)]
#[path = "host_mount/tests.rs"]
mod tests;
