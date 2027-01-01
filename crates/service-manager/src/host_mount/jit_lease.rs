//! Zero-prompt JIT Read-Only Leases (`ADR-0073`) and Process launch origin tracking for
//! `HostMountService`.
//!
//! Keeps raw Host OS paths completely out of `alan-service-manager`: logical `/mnt/catalog/repos/<id>`
//! and `/mnt/workstation/<rel>` targets are resolved to validated relative segments and delegated to
//! `Personal` Root's active [`super::HostMountExport`] to derive strictly read-only, Secret-Guard-enforced,
//! Workstream-lifecycle-bound subtree exports.

use std::path::PathBuf;
use std::sync::Arc;

use alan_agent_engine::SpawnHostMount;
use alan_ap::ErrorCode;
use alan_kernel::{LiveNamespace, Pid};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::delegation::{ensure_no_ambient_child_projections, resolve_child_delegations};
use super::secret_guard::{
    classify_request_secret_guard, default_label, is_unambiguous_layer1_relative_components,
    namespace_paths_strictly_overlap, validate_mount_namespace_path,
};
use super::workstation::{WORKSTATION_GRANT_ID, WORKSTATION_MOUNT_PATH, audit};
use super::{
    Grant, HostMountAccess, HostMountGrantRecord, HostMountRequest, HostMountRequestDocument,
    HostMountService, HostMountStatus, HostMountToolProjection, Projection, RequestState, State,
};
use crate::CatalogService;

/// Provenance tag recorded on Host Mount Grant records derived as zero-prompt JIT Read-Only Leases.
pub const JIT_RO_LEASE_PROVENANCE: &str = "jit-ro-lease";

/// Launch origin class governing automatic JIT Read-Only Lease eligibility.
///
/// Strictly narrowing-only across the Process hierarchy: any child spawned by an
/// [`Self::ExternalTrigger`] Process is unconditionally [`Self::ExternalTrigger`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessLaunchOrigin {
    /// Explicitly user-initiated interactive Root or Workstream (including Tier A MicroVM arenas).
    #[default]
    UserInitiated,
    /// Externally or event-triggered automated worker (e.g. `githubfs` webhook/label dispatch or
    /// untrusted scheduled trigger). Refused zero-prompt JIT Read-Only Leases; forced to pause for
    /// explicit human authorization or manifest allowlisting.
    ExternalTrigger,
}

impl ProcessLaunchOrigin {
    /// Map a boolean `external_trigger` flag into a typed launch origin.
    pub const fn from_external_trigger(external_trigger: bool) -> Self {
        if external_trigger {
            Self::ExternalTrigger
        } else {
            Self::UserInitiated
        }
    }

    /// Monotonically narrow origin from parent to child (an external-trigger parent can never
    /// produce a user-initiated child).
    pub const fn narrow(parent: Self, requested: Self) -> Self {
        match (parent, requested) {
            (Self::UserInitiated, Self::UserInitiated) => Self::UserInitiated,
            _ => Self::ExternalTrigger,
        }
    }
}

pub(super) struct ProcessEntry {
    pub(super) namespace: LiveNamespace,
    pub(super) pinned_guest_services: Option<u32>,
    pub(super) origin: ProcessLaunchOrigin,
}

impl HostMountService {
    /// Attach `/mnt/catalog` so `request_mount` can resolve logical `/mnt/catalog/repos/<id>`
    /// targets without introducing an `Arc` ownership cycle.
    pub fn attach_catalog(&self, catalog: &Arc<CatalogService>) {
        let _ = self.catalog.set(Arc::downgrade(catalog));
    }

    fn start_process_events(&self, pid: Pid) {
        // Retain early records even before the Process opens its first view.
        self.request_events.stream(Some(pid.as_u64()));
        self.events.stream(Some(pid.as_u64()));
    }

    /// Register a Process with an explicit [`ProcessLaunchOrigin`].
    pub fn register_process_with_origin(
        &self,
        pid: Pid,
        namespace: LiveNamespace,
        origin: ProcessLaunchOrigin,
    ) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.start_process_events(pid);
        state.processes.insert(
            pid,
            ProcessEntry {
                namespace,
                pinned_guest_services: None,
                origin,
            },
        );
    }

    /// Register a child Process with explicit host-mount delegations and monotonic origin narrowing.
    pub fn register_child_process_with_origin(
        &self,
        parent_pid: Pid,
        pid: Pid,
        namespace: LiveNamespace,
        requested: &[SpawnHostMount],
        requested_origin: ProcessLaunchOrigin,
    ) -> Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(
            !state.processes.contains_key(&pid),
            "Process {pid:?} is already registered with Host Mount Service"
        );
        ensure_no_ambient_child_projections(&state, parent_pid, &namespace.snapshot())?;
        let delegated = resolve_child_delegations(&state, parent_pid, requested)?;
        let parent_origin = state
            .processes
            .get(&parent_pid)
            .map(|entry| entry.origin)
            .unwrap_or(ProcessLaunchOrigin::ExternalTrigger);
        let origin = ProcessLaunchOrigin::narrow(parent_origin, requested_origin);
        self.start_process_events(pid);

        state.processes.insert(
            pid,
            ProcessEntry {
                namespace: namespace.clone(),
                pinned_guest_services: None,
                origin,
            },
        );
        for projection in delegated {
            namespace.replace_mount(
                &projection.target,
                projection.export.file_tree_for_process(pid.as_u64()),
                projection.access.kernel(),
            );
            state
                .grants
                .get_mut(&projection.grant_id)
                .context("validated delegated grant missing")?
                .projections
                .push(Projection {
                    pid,
                    namespace: namespace.clone(),
                    namespace_path: projection.target,
                    access: projection.access,
                });
            audit(
                &mut state,
                "pass",
                &projection.grant_id,
                "service-manager".to_string(),
                vec![pid.as_u64()],
            );
        }
        Ok(())
    }

    /// Return the effective [`ProcessLaunchOrigin`] for a registered Process.
    pub fn process_launch_origin(&self, pid: Pid) -> Option<ProcessLaunchOrigin> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .processes
            .get(&pid)
            .map(|entry| entry.origin)
    }

    /// Commit one logical `request_mount` document written to `/mnt/host-mount/requests/clone`.
    ///
    /// Evaluates Two-Layer Secret Guard fail-closed and, for eligible user-initiated Workstream
    /// `read_only` requests targeting `/mnt/catalog/repos/<id>` or `/mnt/workstation/<rel>`,
    /// immediately derives and projects a Workstream-lifecycle-bound JIT Read-Only Lease without
    /// emitting a human Yield.
    pub(super) async fn commit_request(
        &self,
        requesting_pid: u64,
        request_id: String,
        bytes: &[u8],
    ) -> std::result::Result<(), ErrorCode> {
        let document: HostMountRequestDocument =
            serde_json::from_slice(bytes).map_err(|_| ErrorCode::BadRequest)?;
        let reason = document.reason.trim().to_string();
        if reason.is_empty() {
            return Err(ErrorCode::BadRequest);
        }
        let explicit_label = match document.label {
            Some(label) => {
                let trimmed = label.trim();
                if trimmed.is_empty() {
                    return Err(ErrorCode::BadRequest);
                }
                Some(trimmed.to_string())
            }
            None => None,
        };

        if let Some(resolved_result) = self
            .resolve_catalog_repo_target(&document.namespace_path)
            .await
        {
            let resolved = match resolved_result {
                Ok(Some(target)) => target,
                Ok(None) => return Err(ErrorCode::NotFound),
                Err(code) => {
                    if code == ErrorCode::NoAccess {
                        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        audit(
                            &mut state,
                            "reject_secret_guard",
                            &request_id,
                            "secret-guard".to_string(),
                            vec![requesting_pid],
                        );
                    }
                    return Err(code);
                }
            };
            let label = explicit_label
                .or(resolved.catalog_repo_id)
                .unwrap_or_else(|| default_label(&resolved.workstation_path));
            return self
                .commit_workstation_request(
                    HostMountRequest {
                        id: request_id,
                        label,
                        namespace_path: resolved.workstation_path,
                        access: document.access,
                        reason,
                        requesting_pid,
                    },
                    resolved.relative_path,
                )
                .await;
        }

        let workstation_rel = match parse_workstation_namespace_path(&document.namespace_path) {
            Ok(rel) => rel,
            Err(ErrorCode::NoAccess) => {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                audit(
                    &mut state,
                    "reject_secret_guard",
                    &request_id,
                    "secret-guard".to_string(),
                    vec![requesting_pid],
                );
                return Err(ErrorCode::NoAccess);
            }
            Err(code) => return Err(code),
        };
        if let Some(rel) = workstation_rel {
            let label = explicit_label.unwrap_or_else(|| default_label(&document.namespace_path));
            return self
                .commit_workstation_request(
                    HostMountRequest {
                        id: request_id,
                        label,
                        namespace_path: document.namespace_path,
                        access: document.access,
                        reason,
                        requesting_pid,
                    },
                    rel,
                )
                .await;
        }

        validate_mount_namespace_path(&document.namespace_path)
            .map_err(|_| ErrorCode::BadRequest)?;
        let label = explicit_label.unwrap_or_else(|| default_label(&document.namespace_path));
        let request = HostMountRequest {
            id: request_id,
            label,
            namespace_path: document.namespace_path,
            access: document.access,
            reason,
            requesting_pid,
        };
        self.enqueue_with_code(request).map_err(|(code, _)| code)?;
        Ok(())
    }

    async fn resolve_catalog_repo_target(
        &self,
        namespace_path: &str,
    ) -> Option<std::result::Result<Option<crate::ResolvedWorkstationTarget>, ErrorCode>> {
        if !namespace_path.starts_with("/mnt/catalog/repos/") {
            return None;
        }
        let Some(catalog) = self.catalog.get().and_then(std::sync::Weak::upgrade) else {
            return Some(Ok(None));
        };
        Some(catalog.resolve_workstation_target(namespace_path).await)
    }

    async fn commit_workstation_request(
        &self,
        request: HostMountRequest,
        relative_path: Vec<String>,
    ) -> std::result::Result<(), ErrorCode> {
        let pid = Pid::new(request.requesting_pid);

        // 1. Always evaluate Two-Layer Secret Guard before checking JIT RO Lease eligibility.
        let precheck = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if request.id.is_empty()
                || state.requests.contains_key(&request.id)
                || state.grants.contains_key(&request.id)
            {
                return Err(ErrorCode::BadRequest);
            }
            match classify_request_secret_guard(&state, &request) {
                Ok(Some(_)) => PrecheckOutcome::EnqueuePending,
                Err((code, _)) => {
                    audit(
                        &mut state,
                        "reject_secret_guard",
                        &request.id,
                        "secret-guard".to_string(),
                        vec![request.requesting_pid],
                    );
                    return Err(code);
                }
                Ok(None) => {
                    let ws_export = state
                        .grants
                        .get(WORKSTATION_GRANT_ID)
                        .filter(|grant| {
                            grant.public.active
                                && grant.public.namespace_path == WORKSTATION_MOUNT_PATH
                                && grant.public.access == HostMountAccess::ReadOnly
                        })
                        .map(|grant| Arc::clone(&grant.export));
                    let mut layer2_secret_target = false;
                    if let Some(export) = &ws_export {
                        if export.is_layer1_excluded(&relative_path) {
                            audit(
                                &mut state,
                                "reject_secret_guard",
                                &request.id,
                                "secret-guard".to_string(),
                                vec![request.requesting_pid],
                            );
                            return Err(ErrorCode::NoAccess);
                        }
                        if export.is_layer2_redacted(&relative_path) {
                            // Layer 2 `secret-redacted` files MUST never auto-derive a JIT lease;
                            // pause as `pending` so explicit single-use human Yield governs access.
                            layer2_secret_target = true;
                        }
                    }

                    // All `read_write` requests and Layer 2 secret files MUST pause as pending
                    // for explicit human Yield.
                    if request.access != HostMountAccess::ReadOnly || layer2_secret_target {
                        PrecheckOutcome::EnqueuePending
                    } else {
                        match (state.processes.get(&pid), ws_export) {
                            (Some(proc_entry), Some(_export))
                                if proc_entry.origin == ProcessLaunchOrigin::ExternalTrigger =>
                            {
                                audit(
                                    &mut state,
                                    "refuse_jit_ro_lease_external_trigger",
                                    &request.id,
                                    format!("process:{}", request.requesting_pid),
                                    vec![request.requesting_pid],
                                );
                                PrecheckOutcome::EnqueuePending
                            }
                            (Some(_), Some(export)) => {
                                if (relative_path.is_empty()
                                    && export.is_default_home_workstation_root())
                                    || has_jit_projection_conflict(
                                        &state,
                                        pid,
                                        &request.namespace_path,
                                    )
                                {
                                    PrecheckOutcome::EnqueuePending
                                } else {
                                    PrecheckOutcome::DeriveJit { export }
                                }
                            }
                            _ => PrecheckOutcome::EnqueuePending,
                        }
                    }
                }
            }
        };

        let ws_export = match precheck {
            PrecheckOutcome::EnqueuePending => {
                self.enqueue_with_code(request).map_err(|(code, _)| code)?;
                return Ok(());
            }
            PrecheckOutcome::DeriveJit { export } => export,
        };

        // 2. Derive the strictly read-only, Secret-Guard-enforced subtree export on a blocking
        //    thread so native canonicalization / directory opening never blocks Tokio workers.
        let ns_for_derive = request.namespace_path.clone();
        let rel_for_derive = relative_path.clone();
        let derived_export = match tokio::task::spawn_blocking(move || {
            ws_export.derive_workstation_read_only_subtree(&ns_for_derive, &rel_for_derive)
        })
        .await
        .map_err(|_| ErrorCode::Io)?
        {
            Ok(export) => export,
            Err(ErrorCode::NoAccess) => {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                audit(
                    &mut state,
                    "reject_secret_guard",
                    &request.id,
                    "secret-guard".to_string(),
                    vec![request.requesting_pid],
                );
                return Err(ErrorCode::NoAccess);
            }
            Err(ErrorCode::SecretRedacted) => {
                // Layer 2 `secret-redacted` files require explicit single-use human Yield.
                self.enqueue_with_code(request).map_err(|(code, _)| code)?;
                return Ok(());
            }
            Err(ErrorCode::NotDirectory) => return Err(ErrorCode::NotDirectory),
            Err(ErrorCode::NotFound | ErrorCode::Unsupported) => {
                // Path does not exist inside the active Workstation Read Root (out-of-domain /
                // narrowed root): fall back to a pending human Yield request.
                self.enqueue_with_code(request).map_err(|(code, _)| code)?;
                return Ok(());
            }
            Err(code) => return Err(code),
        };

        // 3. Commit the lifecycle-bound JIT Read-Only Lease atomically under lock, re-verifying
        //    Workstation Root liveness, caller origin, namespace non-overlap, and native sandbox
        //    backing non-overlap with zero TOCTOU window.
        let candidate_projection = HostMountToolProjection {
            namespace_path: PathBuf::from(&request.namespace_path),
            access: HostMountAccess::ReadOnly,
            export: Arc::clone(&derived_export),
        };
        let mut revoked_superseded: Vec<(String, Vec<u64>)> = Vec::new();
        let (grant_id, namespace_path) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let ws_active = state.grants.get(WORKSTATION_GRANT_ID).is_some_and(|grant| {
                grant.public.active
                    && grant.public.namespace_path == WORKSTATION_MOUNT_PATH
                    && grant.public.access == HostMountAccess::ReadOnly
            });
            let caller_eligible = state
                .processes
                .get(&pid)
                .is_some_and(|entry| entry.origin == ProcessLaunchOrigin::UserInitiated);
            let duplicate =
                state.requests.contains_key(&request.id) || state.grants.contains_key(&request.id);
            let conflict = has_jit_projection_conflict(&state, pid, &request.namespace_path);
            let current_projections =
                collect_existing_projections_for_pid(&state, pid, &request.namespace_path);
            let backing_conflict = self
                .adapter
                .validate_additional_projection(&current_projections, &candidate_projection)
                .is_err();
            if !ws_active || !caller_eligible || duplicate || conflict || backing_conflict {
                derived_export.revoke();
                drop(state);
                if duplicate || backing_conflict {
                    return Err(ErrorCode::BadRequest);
                }
                self.enqueue_with_code(request).map_err(|(code, _)| code)?;
                return Ok(());
            }

            // Retire any superseded exact-path JIT RO Lease held by this same Workstream.
            for (existing_id, grant) in &mut state.grants {
                if !grant.public.active {
                    continue;
                }
                let had_exact = grant
                    .projections
                    .iter()
                    .any(|p| p.pid == pid && p.namespace_path == request.namespace_path);
                if had_exact {
                    grant
                        .projections
                        .retain(|p| p.pid != pid || p.namespace_path != request.namespace_path);
                    if grant.lifecycle_bound_pid == Some(pid) && grant.projections.is_empty() {
                        grant.export.revoke();
                        grant.public.active = false;
                        revoked_superseded.push((existing_id.clone(), vec![pid.as_u64()]));
                    }
                }
            }

            let proc_entry = state.processes.get_mut(&pid).ok_or(ErrorCode::NoAccess)?;
            let prev_gen = proc_entry.namespace.generation();
            let preserve_guest_pin = proc_entry.pinned_guest_services == Some(prev_gen);
            let namespace = proc_entry.namespace.clone();
            namespace.replace_mount(
                &request.namespace_path,
                derived_export.file_tree_for_process(pid.as_u64()),
                HostMountAccess::ReadOnly.kernel(),
            );
            if preserve_guest_pin {
                proc_entry.pinned_guest_services = Some(namespace.generation());
            }

            let id = request.id.clone();
            let ns_path = request.namespace_path.clone();
            let record = HostMountGrantRecord {
                id: id.clone(),
                label: request.label.clone(),
                namespace_path: ns_path.clone(),
                access: HostMountAccess::ReadOnly,
                provenance: JIT_RO_LEASE_PROVENANCE.to_string(),
                active: true,
                owner_pid: Some(pid.as_u64()),
            };
            state.grants.insert(
                id.clone(),
                Grant {
                    history_id: uuid::Uuid::new_v4(),
                    public: record,
                    owner: pid,
                    lifecycle_bound_pid: Some(pid),
                    derived_from_grant: Some(WORKSTATION_GRANT_ID.to_string()),
                    export: derived_export,
                    projections: vec![Projection {
                        pid,
                        namespace,
                        namespace_path: ns_path.clone(),
                        access: HostMountAccess::ReadOnly,
                    }],
                    git_push_scopes: Vec::new(),
                },
            );
            state.requests.insert(
                id.clone(),
                RequestState {
                    request,
                    status: HostMountStatus::Approved,
                    decision_in_progress: true,
                    grant: Some(id.clone()),
                    error: None,
                    secret_override: None,
                },
            );
            audit(
                &mut state,
                "jit_ro_lease_grant",
                &id,
                format!("jit-ro-lease:pid:{}", pid.as_u64()),
                vec![pid.as_u64()],
            );
            (id, ns_path)
        };

        self.bump_generation();
        for (old_id, affected) in revoked_superseded {
            self.append_service_event(
                serde_json::json!({
                    "type": "grant_revoked",
                    "grant_id": old_id,
                    "reason": "superseded_jit_ro_lease",
                }),
                &affected,
            );
        }
        self.append_request_event(&grant_id, HostMountStatus::Approved, Some(&grant_id), None);
        self.append_service_event(
            serde_json::json!({
                "type": "jit_ro_lease_granted",
                "grant_id": grant_id,
                "namespace_path": namespace_path,
                "owner_pid": pid.as_u64(),
                "provenance": JIT_RO_LEASE_PROVENANCE,
            }),
            &[pid.as_u64()],
        );
        Ok(())
    }

    /// Immediately revoke all Workstream-lifecycle-bound grants owned by `pid` when `pid` exits.
    pub(super) fn revoke_lifecycle_bound_on_exit(&self, pid: Pid) {
        let revoked: Vec<(String, Vec<u64>)> = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.processes.remove(&pid);
            state.package_scripts.remove(&pid);
            let mut revoked_ids = Vec::new();
            for (grant_id, grant) in &mut state.grants {
                if grant.lifecycle_bound_pid == Some(pid) && grant.public.active {
                    grant.export.revoke();
                    grant.public.active = false;
                    let mut affected = grant
                        .projections
                        .iter()
                        .map(|projection| {
                            projection.namespace.unmount(&projection.namespace_path);
                            projection.pid.as_u64()
                        })
                        .collect::<Vec<_>>();
                    grant.projections.clear();
                    if !affected.contains(&pid.as_u64()) {
                        affected.push(pid.as_u64());
                    }
                    revoked_ids.push((grant_id.clone(), affected));
                } else {
                    grant.projections.retain(|projection| projection.pid != pid);
                }
            }
            for (grant_id, affected) in &revoked_ids {
                audit(
                    &mut state,
                    "revoke_on_process_exit",
                    grant_id,
                    format!("process-exit:{}", pid.as_u64()),
                    affected.clone(),
                );
            }
            revoked_ids
        };

        if !revoked.is_empty() {
            self.bump_generation();
            for (grant_id, affected) in revoked {
                self.append_service_event(
                    serde_json::json!({
                        "type": "grant_revoked",
                        "grant_id": grant_id,
                        "reason": "workstream_exit",
                    }),
                    &affected,
                );
            }
        }
    }

    /// Cascade revocation to any active grants derived from `parent_grant_id` (for example,
    /// revoking `Personal` Root's `/mnt/workstation` grant revokes all derived JIT RO Leases).
    pub(super) fn collect_and_revoke_derived_grants(
        state: &mut State,
        parent_grant_id: &str,
        actor: &str,
    ) -> Vec<(String, Vec<u64>)> {
        let mut derived = Vec::new();
        let mut guest_pin_updates = Vec::new();
        for (grant_id, grant) in &mut state.grants {
            if grant.public.active && grant.derived_from_grant.as_deref() == Some(parent_grant_id) {
                let is_jit_lease = grant.public.provenance == JIT_RO_LEASE_PROVENANCE;
                grant.export.revoke();
                grant.public.active = false;
                let projections = std::mem::take(&mut grant.projections);
                let mut affected = Vec::with_capacity(projections.len());
                for projection in projections {
                    let prev_gen = projection.namespace.generation();
                    projection.namespace.unmount(&projection.namespace_path);
                    let next_gen = projection.namespace.generation();
                    if is_jit_lease {
                        guest_pin_updates.push((projection.pid, prev_gen, next_gen));
                    }
                    affected.push(projection.pid.as_u64());
                }
                derived.push((grant_id.clone(), affected));
            }
        }
        for (pid, prev_gen, next_gen) in guest_pin_updates {
            if let Some(entry) = state.processes.get_mut(&pid)
                && entry.pinned_guest_services == Some(prev_gen)
            {
                entry.pinned_guest_services = Some(next_gen);
            }
        }
        for (grant_id, affected) in &derived {
            audit(
                state,
                "revoke_derived_jit_ro_lease",
                grant_id,
                actor.to_string(),
                affected.clone(),
            );
        }
        derived
    }
}

enum PrecheckOutcome {
    EnqueuePending,
    DeriveJit {
        export: Arc<dyn super::HostMountExport>,
    },
}

fn has_jit_projection_conflict(state: &State, pid: Pid, namespace_path: &str) -> bool {
    state.grants.values().any(|existing| {
        existing.public.active
            && existing.projections.iter().any(|projection| {
                projection.pid == pid
                    && (namespace_paths_strictly_overlap(
                        namespace_path,
                        &projection.namespace_path,
                    ) || (projection.namespace_path == namespace_path
                        && (projection.access != HostMountAccess::ReadOnly
                            || existing.lifecycle_bound_pid != Some(pid))))
            })
    })
}

pub(super) fn collect_existing_projections_for_pid(
    state: &State,
    pid: Pid,
    replacing_namespace_path: &str,
) -> Vec<HostMountToolProjection> {
    state
        .grants
        .values()
        .filter(|grant| grant.public.active)
        .flat_map(|grant| {
            grant.projections.iter().filter_map(move |projection| {
                if projection.pid != pid || projection.namespace_path == replacing_namespace_path {
                    return None;
                }
                Some(HostMountToolProjection {
                    namespace_path: PathBuf::from(&projection.namespace_path),
                    access: projection.access,
                    export: Arc::clone(&grant.export),
                })
            })
        })
        .collect()
}

/// Parse `/mnt/workstation` or `/mnt/workstation/<rel...>` returning `Ok(Some(rel))`.
/// Returns `Ok(None)` for paths outside `/mnt/workstation`, and `Err(ErrorCode::BadRequest)`
/// for non-normalized `/mnt/workstation` paths.
fn parse_workstation_namespace_path(
    namespace_path: &str,
) -> std::result::Result<Option<Vec<String>>, ErrorCode> {
    if namespace_path != namespace_path.trim() || namespace_path.contains(['\0', '\n', '\r']) {
        return Err(ErrorCode::BadRequest);
    }
    if namespace_path == WORKSTATION_MOUNT_PATH {
        return Ok(Some(Vec::new()));
    }
    let Some(suffix) = namespace_path.strip_prefix("/mnt/workstation/") else {
        return Ok(None);
    };
    if suffix.is_empty() {
        return Err(ErrorCode::BadRequest);
    }
    let mut parts = Vec::new();
    for segment in suffix.split('/') {
        if segment.is_empty()
            || matches!(segment, "." | "..")
            || segment.contains(['/', '\\', '\0', '\n', '\r'])
        {
            return Err(ErrorCode::BadRequest);
        }
        parts.push(segment.to_string());
    }
    let part_refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    if is_unambiguous_layer1_relative_components(&part_refs) {
        return Err(ErrorCode::NoAccess);
    }
    Ok(Some(parts))
}

#[cfg(test)]
#[path = "jit_lease_tests.rs"]
mod tests;
