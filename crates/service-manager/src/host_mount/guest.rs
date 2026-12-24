//! Read-only guest projection for Tier A MicroVM and rootless OCI arenas.
//!
//! Exports only validated guest services (`/mnt/metrics`, `/mnt/github`), active Workstream-bound
//! JIT Read-Only Leases (`/mnt/workstation/...`), and `/agent/self/pid`. Never forwards the
//! process root, conversation, login attachment, writable mounts, or inherited credentials.
use super::*;
use alan_ap::reference::MemFs;
use alan_kernel::Namespace;

const SERVICES: [&str; 2] = [crate::metrics::PATH, "/mnt/github"];

/// Snapshot guard checked on every guest `aP` operation so revocation or namespace mutation
/// invalidates even open guest descriptors immediately.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestProjectionGuard {
    generation: u32,
    has_services: bool,
    lease_grant_ids: Vec<String>,
}

/// Read-only guest namespace together with its live revocation guard.
pub struct GuestProjection {
    pub namespace: Namespace,
    pub guard: GuestProjectionGuard,
}

impl HostMountService {
    /// Called after child service identity checks, metrics narrowing and final mounts.
    pub fn bind_guest_services(&self, pid: Pid, allowed: &[String]) -> Result<()> {
        if !allowed.iter().any(|p| SERVICES.contains(&p.as_str())) {
            return Ok(());
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // A project delegation must never substitute for a service, even if it
        // has the same target name or is mounted below a service directory.
        ensure!(
            !state
                .grants
                .values()
                .any(|g| g.projections.iter().any(|p| p.pid == pid
                    && SERVICES
                        .iter()
                        .any(|s| Path::new(&p.namespace_path).starts_with(s)))),
            "Host Mount overlaps a guest service"
        );
        let entry = state
            .processes
            .get_mut(&pid)
            .context("unknown Workstream")?;
        let (ns, generation) = entry.namespace.snapshot_with_generation();
        for path in SERVICES {
            let expected = usize::from(allowed.iter().any(|p| p == path));
            ensure!(
                ns.union_at(path).len() == expected,
                "guest service delegation mismatch"
            );
        }
        entry.pinned_guest_services = Some(generation);
        Ok(())
    }

    /// Build a fresh read-only projection for one guest connection, combining any pinned guest
    /// services with active Workstream-bound JIT Read-Only Leases.
    pub fn guest_projection(&self, pid: Pid) -> Result<Option<GuestProjection>> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = state.processes.get(&pid).context("unknown Workstream")?;
        let (ns, current) = entry.namespace.snapshot_with_generation();
        let has_services = if let Some(pinned) = entry.pinned_guest_services {
            ensure!(pinned == current, "guest service bindings changed");
            true
        } else {
            false
        };

        let mut lease_mounts: Vec<(String, String, InProcessTransport)> = Vec::new();
        for (grant_id, grant) in &state.grants {
            if !grant.public.active || grant.public.provenance != JIT_RO_LEASE_PROVENANCE {
                continue;
            }
            for projection in &grant.projections {
                if projection.pid == pid && projection.access == HostMountAccess::ReadOnly {
                    lease_mounts.push((
                        grant_id.clone(),
                        projection.namespace_path.clone(),
                        grant.export.file_tree_for_process(pid.as_u64()),
                    ));
                }
            }
        }
        lease_mounts.sort_by(|left, right| left.1.cmp(&right.1));

        if !has_services && lease_mounts.is_empty() {
            return Ok(None);
        }

        let mut guest = if has_services {
            let projected = ns
                .project_mounts(
                    SERVICES
                        .into_iter()
                        .filter(|p| !ns.union_at(p).is_empty())
                        .map(|p| (p, p, Access::ReadOnly)),
                )
                .map_err(|_| anyhow::anyhow!("guest service projection unavailable"))?;
            ensure!(
                projected
                    .describe()
                    .iter()
                    .all(|(p, _)| SERVICES.contains(&p.as_str())),
                "unexpected guest submount"
            );
            projected
        } else {
            Namespace::new()
        };

        let mut lease_grant_ids = Vec::with_capacity(lease_mounts.len());
        for (grant_id, mount_path, tree) in lease_mounts {
            ensure!(
                !SERVICES
                    .iter()
                    .any(|service| Path::new(&mount_path).starts_with(service)),
                "JIT Read-Only Lease overlaps a guest service"
            );
            guest.mount(&mount_path, tree, Access::ReadOnly);
            lease_grant_ids.push(grant_id);
        }

        guest.mount(
            "/agent/self",
            InProcessTransport::new(Arc::new(MemFs::with_read_only_file(
                "pid",
                format!("{}\n", pid.as_u64()),
            ))),
            Access::ReadOnly,
        );
        Ok(Some(GuestProjection {
            namespace: guest,
            guard: GuestProjectionGuard {
                generation: current,
                has_services,
                lease_grant_ids,
            },
        }))
    }

    /// A fresh read-only projection for one guest connection. Never forward the
    /// process root, conversation, login attachment or inherited credentials.
    pub fn guest_namespace(&self, pid: Pid) -> Result<Option<Namespace>> {
        Ok(self.guest_projection(pid)?.map(|proj| proj.namespace))
    }

    /// Verify that a previously built [`GuestProjectionGuard`] is still valid: the Process is
    /// still live, its namespace generation has not mutated, any pinned guest services remain
    /// intact, and every projected JIT Read-Only Lease is still active and held by `pid`.
    pub fn guest_projection_live(&self, pid: Pid, guard: &GuestProjectionGuard) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = state.processes.get(&pid) else {
            return false;
        };
        if entry.namespace.generation() != guard.generation {
            return false;
        }
        if guard.has_services && entry.pinned_guest_services != Some(guard.generation) {
            return false;
        }
        guard.lease_grant_ids.iter().all(|grant_id| {
            state.grants.get(grant_id).is_some_and(|grant| {
                grant.public.active
                    && grant.public.provenance == JIT_RO_LEASE_PROVENANCE
                    && grant.projections.iter().any(|projection| {
                        projection.pid == pid && projection.access == HostMountAccess::ReadOnly
                    })
            })
        })
    }

    /// Existing fids retain their backing tree after unmount. Check the live
    /// generation on every guest request, including reads of open descriptors.
    pub fn guest_services_live(&self, pid: Pid) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        matches!(
            state.processes.get(&pid),
            Some(entry) if entry.pinned_guest_services == Some(entry.namespace.generation())
        )
    }
}
