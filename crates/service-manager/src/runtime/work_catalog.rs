//! Project Ledger discovery for local clients. Lives in the login namespace only:
//! a child (including an isolated Arena contender) has its own mount table.

use std::sync::Arc;

use alan_agent_engine::{
    ProjectWorkstreamStoreRef, load_project_binding, load_project_ledger,
    runtime::{PROJECT_BINDING_VERSION, PROJECT_LEDGER_VERSION, WORKSTREAM_RECORD_VERSION},
};
use alan_ap::{ErrorCode, InProcessTransport};
use alan_kernel::Access;
use sha2::{Digest, Sha256};

use crate::{
    LocalEntryService,
    flat_fs::{FlatFileService, FlatServiceFs},
};

pub(super) fn mount(local_entry: &LocalEntryService, store: ProjectWorkstreamStoreRef) {
    let fs = FlatServiceFs::new(Arc::new(WorkCatalog(store)));
    local_entry.mount_service(
        "/mnt/work",
        InProcessTransport::new(Arc::new(fs)),
        Access::ReadOnly,
    );
}

struct WorkCatalog(ProjectWorkstreamStoreRef);

#[async_trait::async_trait]
impl FlatFileService for WorkCatalog {
    fn files(&self) -> &'static [(&'static str, bool)] {
        &[("catalog", false)]
    }

    async fn read(&self, name: &str) -> Result<Vec<u8>, ErrorCode> {
        if name != "catalog" {
            return Err(ErrorCode::NotFound);
        }
        let store = self.0.clone();
        tokio::task::spawn_blocking(move || snapshot(&store))
            .await
            .map_err(|_| ErrorCode::Io)?
    }

    async fn commit(&self, _: &str, _: &[u8]) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
}

fn snapshot(store: &ProjectWorkstreamStoreRef) -> Result<Vec<u8>, ErrorCode> {
    let binding = load_project_binding(&store.projects_root, &store.project_key)
        .map_err(|_| ErrorCode::Io)?
        .ok_or(ErrorCode::NoAccess)?;
    if binding.version != PROJECT_BINDING_VERSION || binding.grant_ref != store.grant_ref {
        return Err(ErrorCode::NoAccess);
    }
    let mut ledger =
        load_project_ledger(&store.projects_root, &store.project_key).map_err(|_| ErrorCode::Io)?;
    if ledger.version != PROJECT_LEDGER_VERSION {
        return Err(ErrorCode::Unsupported);
    }
    for stream in &mut ledger.streams {
        if stream.version != WORKSTREAM_RECORD_VERSION {
            return Err(ErrorCode::Unsupported);
        }
        // Legacy records contain Host paths and bare /proc/<pid> strings.
        // Expose equality within this project, never a path to open or a live identity.
        for reference in [
            &mut stream.last_checkpoint_ref,
            &mut stream.rollout_ref,
            &mut stream.worktree_ref,
        ] {
            *reference = reference
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|value| {
                    let mut digest = Sha256::new();
                    digest.update(store.project_key.as_bytes());
                    digest.update([0]);
                    digest.update(value.as_bytes());
                    format!("sha256:{}", hex::encode(digest.finalize()))
                });
        }
    }
    serde_json::to_vec(&ledger).map_err(|_| ErrorCode::Io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProcessLaunchContext;
    use crate::{ServiceManager, ServiceManagerConfig};
    use alan_agent_engine::{
        AgentProcessConfig, LlmClient, ProjectLedger, ProjectStartupContext, ToolRegistry,
        WorkstreamPersistence, WorkstreamRecord, bind_project_dir, unbind_project_dir,
        upsert_workstream,
    };
    use alan_llm::MockLlmProvider;
    use alan_shell::Shell;

    const PATH: &str = "/mnt/work/catalog";

    async fn boot(context: Option<ProjectStartupContext>, ephemeral: bool) -> ServiceManager {
        let mut process = AgentProcessConfig::default();
        process.set_project_startup_context(context);
        let config = ServiceManagerConfig::ephemeral(
            process,
            ProcessLaunchContext::root(),
            LlmClient::new(MockLlmProvider::new()),
            ToolRegistry::new(),
        )
        .with_ephemeral_rollout(ephemeral);
        ServiceManager::boot(config).await.unwrap()
    }

    #[tokio::test]
    async fn local_clients_open_current_ledger_only_for_bound_project() {
        let projects = tempfile::tempdir().unwrap();
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let root = projects.path();
        let first = bind_project_dir(root, a.path(), None).unwrap();
        let other = bind_project_dir(root, b.path(), None).unwrap();
        let context = ProjectStartupContext::load_read_only(root, &first).unwrap();
        let manager = boot(Some(context), false).await;
        let shell = Shell::new(InProcessTransport::new(
            manager.local_entry().namespace_for_local_client(),
        ));
        let agent = Shell::new(manager.root_namespace.clone());
        assert_eq!(agent.cat(PATH).await, Err(ErrorCode::NotFound));
        let mut record = WorkstreamRecord::new("one", "scope", WorkstreamPersistence::Persistent);
        record.last_checkpoint_ref = Some("/private/rollouts/path".into());
        record.rollout_ref = record.last_checkpoint_ref.clone();
        record.worktree_ref = Some("/private/worktree".into());
        record.budget_profile = Some("small".into());
        record.model_override = Some("model".into());
        upsert_workstream(root, &other.project_key, record.clone()).unwrap();
        let empty: ProjectLedger = serde_json::from_slice(&shell.cat(PATH).await.unwrap()).unwrap();
        assert_eq!(empty.project_key, first.project_key);
        assert!(empty.streams.is_empty());
        assert!(
            !alan_agent_engine::ledger_path(root, &first.project_key)
                .unwrap()
                .exists()
        );

        upsert_workstream(root, &first.project_key, record.clone()).unwrap();
        let bytes = shell.cat(PATH).await.unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("/private/"));
        let ledger: ProjectLedger = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(ledger.streams.len(), 1);
        let stream = &ledger.streams[0];
        assert_eq!(stream.budget_profile, record.budget_profile);
        assert_eq!(stream.model_override, record.model_override);
        assert_eq!(stream.last_checkpoint_ref, stream.rollout_ref);
        assert!(stream.rollout_ref.as_ref().unwrap().starts_with("sha256:"));
        assert_ne!(stream.rollout_ref, stream.worktree_ref);
        assert_eq!(shell.write(PATH, b"{}").await, Err(ErrorCode::NoAccess));
        assert_eq!(shell.cat(PATH).await.unwrap(), bytes);
        let path = alan_agent_engine::ledger_path(root, &first.project_key).unwrap();
        let original = std::fs::read(&path).unwrap();
        std::fs::write(&path, b"{").unwrap();
        assert_eq!(shell.cat(PATH).await, Err(ErrorCode::Io));
        std::fs::write(&path, &original).unwrap();
        unbind_project_dir(root, a.path()).unwrap();
        assert_eq!(shell.cat(PATH).await, Err(ErrorCode::NoAccess));
        manager.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn no_catalog_for_ephemeral_or_unbound_sessions() {
        let projects = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let binding = bind_project_dir(projects.path(), dir.path(), None).unwrap();
        let context = ProjectStartupContext::load_read_only(projects.path(), &binding).unwrap();
        for (binding, ephemeral) in [(Some(context), true), (None, false)] {
            let manager = boot(binding, ephemeral).await;
            let shell = Shell::new(InProcessTransport::new(
                manager.local_entry().namespace_for_local_client(),
            ));
            assert_eq!(shell.cat(PATH).await, Err(ErrorCode::NotFound));
            manager.shutdown().await.unwrap();
        }
    }
}
