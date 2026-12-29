//! Independent project history. Never consult or publish the selected Root rollout.
use super::{HostMountService, Pid, RootAgentTemplate, history_discovery::*};
use alan_agent_engine::{AgentRuntimeStoreBindings, runtime::RuntimeStartupMetadata};
use alan_ap::ErrorCode;
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    sync::{Arc, Weak},
};

type PrepareProject = dyn Fn(Pid) -> Result<(String, Vec<String>)> + Send + Sync;

#[derive(Clone)]
pub(super) struct ProjectLaunch {
    pub prepare: Arc<PrepareProject>,
    pub selection: Option<(String, String)>,
}

pub(super) struct SessionHistory {
    pid: u64,
    mounts: Weak<HostMountService>,
    grants: Vec<String>,
    scope: HistoryProjectScope,
    stores: AgentRuntimeStoreBindings,
    source: Option<(String, File)>,
}

impl ProjectLaunch {
    pub fn prepare(
        self,
        pid: Pid,
        mounts: &Arc<HostMountService>,
        template: &mut RootAgentTemplate,
    ) -> Result<Option<SessionHistory>> {
        let (key, grants) = (self.prepare)(pid)?;
        let Some(mut stores) = template
            .process
            .store_bindings
            .clone()
            .filter(|_| !template.ephemeral_rollout && !template.process.ephemeral_context)
        else {
            ensure!(
                self.selection.is_none(),
                "durable project history unavailable"
            );
            return Ok(None);
        };
        let first = grants
            .first()
            .and_then(|id| mounts.grant_record(id))
            .context("project grant unavailable")?;
        let scope = HistoryProjectScope::from_cwd(Some(&first.namespace_path))
            // v1 recorded mounts alone and could contain another project's memory.
            .bound(&format!("session-v2:{key}"))
            .with_label(Some(first.label));
        // Publish under the bound scope from the very first recorder write.
        // The shared Root scanner must never see a session as a legacy "/" rollout,
        // including before index insertion or after index eviction.
        let fingerprint = scope
            .project_fingerprint
            .as_deref()
            .context("missing project scope")?;
        stores.rollouts = stores.rollouts.join("sessions").join(fingerprint);
        template.process.store_bindings = Some(stores.clone());
        let mut history = SessionHistory {
            pid: pid.as_u64(),
            mounts: Arc::downgrade(mounts),
            grants,
            scope,
            stores,
            source: None,
        };
        ensure!(history.authorized(), "project grant changed");
        if let Some((expected, id)) = self.selection {
            ensure!(
                history.scope.project_fingerprint.as_ref() == Some(&expected),
                "project scope changed"
            );
            let (path, entry) =
                resolve_authorized_rollout_file(&history.stores, &history.scope, &id)?;
            ensure!(
                entry.rollout_id == id && entry.corrupt_lines == 0,
                "unverified project recording"
            );
            let lock = lock_session_source(&path, &id)?;
            ensure!(history.authorized(), "project grant changed");
            template.process.recovery_rollout_path = Some(path);
            history.source = Some((id, lock));
        }
        Ok(Some(history))
    }
}

impl SessionHistory {
    pub fn fingerprint(&self) -> Option<String> {
        self.scope.project_fingerprint.clone()
    }
    fn authorized(&self) -> bool {
        self.mounts.upgrade().is_some_and(|mounts| {
            self.grants
                .iter()
                .all(|id| mounts.process_holds_grant(Pid::new(self.pid), id))
        })
    }

    pub fn publish(
        mut self,
        agent: &alan_agentfs::AgentFs,
        startup: &RuntimeStartupMetadata,
        boot: uuid::Uuid,
    ) -> Result<()> {
        let source = self.source.take();
        let expected = source.as_ref().map(|(id, _)| id);
        let current = startup.rollout_id.clone();
        ensure!(
            self.authorized()
                && startup.durability.durable
                && current.is_some()
                && current.as_ref() != expected
                && startup.resumed_from_rollout_id.as_ref() == expected,
            "independent session recovery unconfirmed"
        );
        let path = startup
            .rollout_path
            .as_deref()
            .context("missing project recording")?;
        record_session_scope(
            path,
            self.scope
                .project_fingerprint
                .as_deref()
                .context("missing session fingerprint")?,
        )?;
        let receipt = serde_json::to_vec(&serde_json::json!({
            "boot_id": boot, "pid": self.pid,
            "active_project_fingerprint": self.scope.project_fingerprint,
            "current_rollout_id": current, "source_rollout_id": expected,
        }))?;
        agent.bind_session_history(move |catalog| {
            if !self.authorized() {
                return Err(ErrorCode::NoAccess);
            }
            if !catalog {
                return Ok(receipt.clone());
            }
            let mut catalog =
                discover_rollout_history(&self.stores, &self.scope, current.as_deref(), None, 64);
            catalog.diagnostics.clear();
            catalog.excluded_cross_project_count = 0;
            for entry in &mut catalog.entries {
                entry.file_name = None;
            }
            if !self.authorized() {
                return Err(ErrorCode::NoAccess);
            }
            serde_json::to_vec(&catalog).map_err(|_| ErrorCode::Io)
        })?;
        Ok(())
    }
}
