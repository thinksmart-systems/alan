//! `ToolExecutionAuthority` projection and direct delegated-grant activation for `HostMountService`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use alan_agent_engine::GitPushDelegationScope;
use alan_agent_engine::tools::{
    ToolExecutionAdapter, ToolExecutionAuthority, ToolExecutionBinding,
};
use alan_kernel::Pid;
use anyhow::{Context, Result, ensure};

use super::{
    Grant, HostMountAccess, HostMountExport, HostMountExportAdapter, HostMountGrantRecord,
    HostMountService, HostMountToolProjection, Projection, audit, namespace_paths_strictly_overlap,
    validate_child_or_direct_mount_namespace_path,
};

#[derive(Debug, Default)]
pub struct UnavailableHostMountExportAdapter;

impl HostMountExportAdapter for UnavailableHostMountExportAdapter {
    fn tool_execution_adapter(
        &self,
        _projections: &[HostMountToolProjection],
        _requested_namespace_cwd: &Path,
    ) -> Result<Arc<dyn ToolExecutionAdapter>> {
        anyhow::bail!("Host Mount Tool adapter is unavailable")
    }
}

/// Read-only native `scripts/` directory belonging to an active package on a Process.
///
/// Kept separate from `/mnt` Host Mount grants so it never appears in `/mnt/host-mount`
/// grant records, audit logs, prompts, or events, and can never widen write authority.
#[derive(Clone)]
pub struct PackageScriptProjection {
    pub namespace_path: PathBuf,
    host_path: PathBuf,
}

impl std::fmt::Debug for PackageScriptProjection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PackageScriptProjection")
            .field("namespace_path", &self.namespace_path)
            .finish_non_exhaustive()
    }
}

impl PackageScriptProjection {
    pub fn new(namespace_path: PathBuf, host_path: PathBuf) -> Self {
        Self {
            namespace_path,
            host_path,
        }
    }

    pub fn host_path(&self) -> &Path {
        &self.host_path
    }
}

impl HostMountService {
    /// Read the count and Process-local namespace generation under the same
    /// lock. Replacing one grant with another can leave the count unchanged.
    pub(crate) fn mount_observation(&self, pid: Pid) -> Option<(usize, u32)> {
        let state = self.state.lock().ok()?;
        let generation = state.processes.get(&pid)?.namespace.generation();
        Some((Self::active_roots(&state, pid).len(), generation))
    }

    fn active_roots(state: &super::State, pid: Pid) -> Vec<PathBuf> {
        let mut roots = state
            .grants
            .values()
            .filter(|grant| grant.public.active)
            .flat_map(|grant| {
                grant
                    .projections
                    .iter()
                    .filter(|projection| projection.pid == pid)
                    .map(|projection| PathBuf::from(&projection.namespace_path))
            })
            .collect::<Vec<_>>();
        roots.sort();
        roots.dedup();
        roots
    }

    /// Bind active package `scripts/` directories for read-only shell sandbox projection on `pid`.
    /// Never registers a `/mnt` Host Mount grant or audit entry.
    pub fn set_process_package_scripts(&self, pid: Pid, scripts: Vec<PackageScriptProjection>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if scripts.is_empty() {
            state.package_scripts.remove(&pid);
        } else {
            state.package_scripts.insert(pid, scripts);
        }
    }
    /// Activate a pre-authorized native Host Mount directly onto `pid` with narrow
    /// standing `git push` scopes (for Host-validated saved project delegations).
    #[allow(
        clippy::too_many_arguments,
        reason = "Direct host-validated grant projection takes explicit handle metadata, access, and git push scopes"
    )]
    pub fn grant_direct_with_scopes(
        &self,
        pid: Pid,
        id: String,
        label: String,
        namespace_path: String,
        access: HostMountAccess,
        export: Arc<dyn HostMountExport>,
        provenance: impl Into<String>,
        git_push_scopes: Vec<GitPushDelegationScope>,
    ) -> Result<HostMountGrantRecord> {
        ensure!(!id.trim().is_empty(), "Host Mount grant id is empty");
        ensure!(!label.trim().is_empty(), "Host Mount label is empty");
        validate_child_or_direct_mount_namespace_path(&namespace_path)?;

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let namespace = state
            .processes
            .get(&pid)
            .map(|entry| entry.namespace.clone())
            .with_context(|| format!("unknown Process {pid:?}"))?;
        ensure!(
            !state.requests.contains_key(&id),
            "duplicate Host Mount id `{id}`"
        );
        ensure!(
            !state.grants.iter().any(|(_, existing)| {
                existing.public.active
                    && existing.projections.iter().any(|projection| {
                        projection.pid == pid
                            && (projection.namespace_path == namespace_path
                                || namespace_paths_strictly_overlap(
                                    &namespace_path,
                                    &projection.namespace_path,
                                ))
                    })
            }),
            "Host Mount namespace path overlaps an active Process projection"
        );

        let provenance = provenance.into();
        let record = if let Some(existing) = state.grants.get_mut(&id) {
            ensure!(
                existing.public.active
                    && existing.public.namespace_path == namespace_path
                    && existing.public.access == access
                    && existing.public.provenance == provenance
                    && existing.git_push_scopes == git_push_scopes,
                "Host Mount id `{id}` already exists with incompatible revision, path, access, or push scopes; revoke the existing grant first"
            );
            namespace.replace_mount(
                &namespace_path,
                existing.export.file_tree_for_process(pid.as_u64()),
                access.kernel(),
            );
            existing.projections.push(Projection {
                pid,
                namespace,
                namespace_path,
                access,
            });
            existing.public.clone()
        } else {
            let record = HostMountGrantRecord {
                id: id.clone(),
                label,
                namespace_path: namespace_path.clone(),
                access,
                provenance,
                active: true,
                owner_pid: None,
            };
            namespace.replace_mount(
                &namespace_path,
                export.file_tree_for_process(pid.as_u64()),
                access.kernel(),
            );
            state.grants.insert(
                id.clone(),
                Grant {
                    history_id: uuid::Uuid::new_v4(),
                    public: record.clone(),
                    owner: pid,
                    lifecycle_bound_pid: None,
                    derived_from_grant: None,
                    export,
                    projections: vec![Projection {
                        pid,
                        namespace,
                        namespace_path,
                        access,
                    }],
                    git_push_scopes,
                },
            );
            record
        };
        audit(
            &mut state,
            "grant_direct",
            &id,
            "host-delegation".to_string(),
            vec![pid.as_u64()],
        );
        drop(state);
        self.bump_generation();
        self.append_service_event(
            serde_json::json!({
                "type": "grant_activated",
                "grant_id": id,
            }),
            &[pid.as_u64()],
        );
        Ok(record)
    }
}

impl ToolExecutionAuthority for HostMountService {
    fn presentation_scope(&self, pid: u64) -> Option<String> {
        let state = self.state.lock().ok()?;
        let grants = state
            .grants
            .iter()
            .flat_map(|(id, grant)| {
                grant
                    .projections
                    .iter()
                    .filter(move |p| grant.public.active && p.pid.as_u64() == pid)
                    .map(move |p| (id, &p.namespace_path, p.access))
            })
            .collect::<Vec<_>>();
        if grants.is_empty() {
            return None;
        }
        serde_json::to_string(&(self.generation(), grants)).ok()
    }

    fn authority_revision(&self, _pid: u64) -> Option<u64> {
        Some(u64::from(self.generation()))
    }

    fn git_push_delegations(&self, pid: u64) -> Vec<GitPushDelegationScope> {
        let Ok(state) = self.state.lock() else {
            return Vec::new();
        };
        let pid = Pid::new(pid);
        state
            .grants
            .values()
            .filter(|grant| {
                grant.public.active
                    && grant
                        .projections
                        .iter()
                        .any(|projection| projection.pid == pid)
            })
            .flat_map(|grant| grant.git_push_scopes.iter().cloned())
            .collect()
    }

    fn project_knowledge_roots(&self, pid: u64) -> Vec<PathBuf> {
        let Ok(state) = self.state.lock() else {
            return Vec::new();
        };
        let pid = Pid::new(pid);
        Self::active_roots(&state, pid)
    }

    fn reconcile(
        &self,
        pid: u64,
        mut binding: ToolExecutionBinding,
    ) -> Result<ToolExecutionBinding> {
        let pid = Pid::new(pid);
        let requested_namespace_cwd = binding.namespace_cwd.clone();
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut cwd_grants = Vec::new();
        let projections = state
            .grants
            .values()
            .filter_map(|grant| {
                if !grant.public.active {
                    return None;
                }
                grant
                    .projections
                    .iter()
                    .find(|projection| projection.pid == pid)
                    .map(|projection| {
                        cwd_grants.push((
                            PathBuf::from(&projection.namespace_path),
                            grant.public.id.clone(),
                        ));
                        HostMountToolProjection {
                            namespace_path: PathBuf::from(&projection.namespace_path),
                            access: projection.access,
                            export: grant.export.clone(),
                        }
                    })
            })
            .collect::<Vec<_>>();
        let package_scripts = state.package_scripts.get(&pid).cloned().unwrap_or_default();
        drop(state);

        binding.clear_adapter();
        if !projections.is_empty() {
            binding.set_adapter(self.adapter.tool_execution_adapter_with_package_scripts(
                &projections,
                &package_scripts,
                &requested_namespace_cwd,
            )?);
        }
        let selected_grant = cwd_grants
            .iter()
            .filter(|(path, _)| binding.namespace_cwd.starts_with(path))
            .max_by_key(|(path, _)| path.components().count())
            .map(|(_, id)| id.clone());
        ensure!(
            binding
                .cwd_grant_id
                .as_ref()
                .is_none_or(|id| Some(id) == selected_grant.as_ref()),
            "Process cwd grant was revoked or replaced; choose an explicit directory"
        );
        binding.cwd_grant_id = selected_grant;
        Ok(binding)
    }
}
