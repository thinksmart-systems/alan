//! Only a child with explicit, validated service delegation can export guest files.
use super::*;
use alan_ap::reference::MemFs;
use alan_kernel::Namespace;

const SERVICES: [&str; 2] = [crate::metrics::PATH, "/mnt/github"];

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
        let (live, pinned) = state
            .processes
            .get_mut(&pid)
            .context("unknown Workstream")?;
        let (ns, generation) = live.snapshot_with_generation();
        for path in SERVICES {
            let expected = usize::from(allowed.iter().any(|p| p == path));
            ensure!(
                ns.union_at(path).len() == expected,
                "guest service delegation mismatch"
            );
        }
        *pinned = Some(generation);
        Ok(())
    }

    /// A fresh read-only projection for one guest connection. Never forward the
    /// process root, conversation, login attachment or inherited credentials.
    pub fn guest_namespace(&self, pid: Pid) -> Result<Option<Namespace>> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (live, pinned) = state.processes.get(&pid).context("unknown Workstream")?;
        let Some(generation) = pinned else {
            return Ok(None);
        };
        let (ns, current) = live.snapshot_with_generation();
        ensure!(*generation == current, "guest service bindings changed");
        let mut guest = ns
            .project_mounts(
                SERVICES
                    .into_iter()
                    .filter(|p| !ns.union_at(p).is_empty())
                    .map(|p| (p, p, Access::ReadOnly)),
            )
            .map_err(|_| anyhow::anyhow!("guest service projection unavailable"))?;
        ensure!(
            guest
                .describe()
                .iter()
                .all(|(p, _)| SERVICES.contains(&p.as_str())),
            "unexpected guest submount"
        );
        guest.mount(
            "/agent/self",
            InProcessTransport::new(Arc::new(MemFs::with_read_only_file(
                "pid",
                format!("{}\n", pid.as_u64()),
            ))),
            Access::ReadOnly,
        );
        Ok(Some(guest))
    }

    /// Existing fids retain their backing tree after unmount. Check the live
    /// generation on every guest request, including reads of open descriptors.
    pub fn guest_services_live(&self, pid: Pid) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        matches!(state.processes.get(&pid), Some((live,Some(pinned))) if live.generation() == *pinned)
    }
}
