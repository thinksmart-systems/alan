//! Synchronous authority withdrawal and confirmation of native command shutdown.
use super::{HostMountService, JIT_RO_LEASE_PROVENANCE, audit};
use anyhow::{Context, Result};

impl HostMountService {
    /// Close new admissions before waiting for just these exports' command groups.
    /// Retained inactive grants let a caller retry an unconfirmed revocation.
    pub async fn revoke_and_wait(&self, grant_id: &str, actor: impl Into<String>) -> Result<()> {
        self.revoke(grant_id, actor)?;
        let leases = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .grants
                .iter()
                .filter(|(id, grant)| {
                    id.as_str() == grant_id || grant.derived_from_grant.as_deref() == Some(grant_id)
                })
                .filter_map(|(_, grant)| grant.export.command_lease())
                .collect::<Vec<_>>()
        };
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            for lease in leases {
                lease.drained().await?;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("grant withdrawn, command shutdown unconfirmed")??;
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
}
