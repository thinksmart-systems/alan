//! `AgentRuntimeService` lifecycle hooks for `/agent/history` and Root rollout switching.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use alan_agent_engine::{
    AgentRuntimeStoreBindings, ProjectSummaryEdit, delete_project_summary, edit_project_summary,
    inspect_project_summary, rollback_project_summary,
};
use alan_ap::ErrorCode;
use anyhow::Result;
use serde::Deserialize;

use super::{
    HistoryCoverage, HistoryDiscoveryService, HistoryProjectScope, RolloutHistoryCatalog, ownership,
};
use crate::agent_runtime::root_recovery::RootRolloutState;

#[derive(Default, PartialEq, Eq)]
pub(super) struct HistoryContext {
    pub(super) stores: Option<AgentRuntimeStoreBindings>,
    pub(super) scope: HistoryProjectScope,
    pub(super) current: RootRolloutState,
    pub(super) root_pid: Option<u64>,
    pub(super) ephemeral: bool,
}

impl HistoryContext {
    pub(super) fn current_id(&self) -> Option<String> {
        match &self.current {
            RootRolloutState::Durable(path) | RootRolloutState::Recovered { path, .. } => {
                ownership::read_rollout_id_header(path)
            }
            RootRolloutState::NotStarted | RootRolloutState::NoDurableRollout => None,
        }
    }

    pub(super) fn resume_source(
        &self,
        catalog: &RolloutHistoryCatalog,
        stores: &AgentRuntimeStoreBindings,
    ) -> Option<&str> {
        let RootRolloutState::Recovered {
            pid,
            path,
            id,
            source_path,
            source_id,
        } = &self.current
        else {
            return None;
        };
        // Both files must still be visible in the same complete, authorized scan.
        // A query, a duplicate ID, deletion or a changed binding can hide the link.
        let matches = |key: &str, file: &Path, live: bool| {
            catalog.entries.iter().any(|entry| {
                entry.rollout_id == key
                    && entry.live == Some(live)
                    && entry
                        .file_name
                        .as_ref()
                        .is_some_and(|name| stores.rollouts.join(name) == file)
            })
        };
        (self.root_pid == Some(*pid)
            && catalog.coverage == HistoryCoverage::Complete
            && catalog.current_rollout_id.as_ref() == Some(id)
            && source_id != id
            && ownership::valid_id(source_id)
            && matches(id, path, true)
            && matches(source_id, source_path, false))
        .then_some(source_id.as_str())
    }
}

/// Action requested for the next Root Agent launch after `/agent/history/ctl`.
#[derive(Debug, Clone)]
pub(in crate::agent_runtime) enum PendingRootRolloutSwitch {
    Resume(PathBuf),
    Fresh,
}

impl crate::agent_runtime::AgentRuntimeService {
    pub(in crate::agent_runtime) async fn ensure_history_service_bound(self: &Arc<Self>) {
        self.history_bound
            .get_or_init(|| async {
                let service_for_ctx = Arc::clone(self);
                let service_for_switch = Arc::clone(self);
                let service_for_mem = Arc::clone(self);
                let history_service = Arc::new(
                    HistoryDiscoveryService::new(
                        Arc::new(move || {
                            let service = Arc::clone(&service_for_ctx);
                            Box::pin(async move { service.current_history_context().await })
                        }),
                        Arc::new(move |next_path| {
                            let service = Arc::clone(&service_for_switch);
                            Box::pin(async move { service.switch_root_rollout(next_path).await })
                        }),
                    )
                    .with_memory_store_provider(Arc::new(move || {
                        let template = service_for_mem
                            .last_root_template
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        template
                            .as_ref()
                            .and_then(|t| t.process.memory_store_backing.clone())
                    })),
                );
                let fs = Arc::new(crate::flat_fs::FlatServiceFs::new(history_service));
                self.agent_root.bind_history_server(fs).await;
            })
            .await;
    }

    pub(in crate::agent_runtime) fn resolve_active_project_scope(
        &self,
        pid: Option<u64>,
        fallback_cwd: &Path,
        binding: Option<&str>,
    ) -> HistoryProjectScope {
        let scope = HistoryProjectScope::from_cwd(Some(&fallback_cwd.to_string_lossy()));
        if let Some(key) = binding {
            return scope.bound(key);
        }
        let Some((id, label)) = pid
            .zip(scope.project_cwd.as_deref())
            .and_then(|(pid, cwd)| self.host_mount.history_projection(pid, Path::new(cwd)))
        else {
            return scope;
        };
        scope
            .with_fingerprint(Some(format!("grant-{id}")))
            .with_label(Some(label))
    }

    async fn current_history_context(&self) -> HistoryContext {
        let (stores, cwd, ephemeral, binding) = {
            let template = self
                .last_root_template
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match template.as_ref() {
                Some(t) => (
                    t.process.store_bindings.clone(),
                    t.process.namespace_cwd.clone(),
                    t.ephemeral_rollout,
                    t.process
                        .project_startup_context
                        .as_ref()
                        .map(|c| c.store.project_key.clone()),
                ),
                None => (None, PathBuf::from("/"), false, None),
            }
        };
        let root_pid = self.active_root_pid();
        let scope = self.resolve_active_project_scope(root_pid, &cwd, binding.as_deref());
        let current = self
            .current_root_rollout
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        HistoryContext {
            stores,
            scope,
            current,
            root_pid: root_pid.filter(|pid| {
                matches!(
                    self.procfs
                        .try_observe_process_lifecycle(alan_kernel::Pid::new(*pid)),
                    Some((alan_kernel::Status::Running, _))
                )
            }),
            ephemeral,
        }
    }

    pub(in crate::agent_runtime) async fn prepare_root_template_recovery(
        &self,
        template: &mut crate::agent_runtime::RootAgentTemplate,
    ) -> Result<()> {
        *self
            .last_root_template
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(template.clone());
        let pending_switch = self
            .next_root_rollout
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let active_pid = *self
            .active_root_pid
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let scope = self.resolve_active_project_scope(
            active_pid,
            &template.process.namespace_cwd,
            template
                .process
                .project_startup_context
                .as_ref()
                .map(|c| c.store.project_key.as_str()),
        );

        let mut current = self
            .current_root_rollout
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut resume_previous = template.resume_persisted_rollout && !template.ephemeral_rollout;
        let mut resume_id = if !template.ephemeral_rollout {
            template.resume_rollout_id.as_deref()
        } else {
            None
        };
        match pending_switch {
            Some(PendingRootRolloutSwitch::Resume(path)) => {
                *current = RootRolloutState::Durable(path);
                template.process.recovery_rollout_path = None;
                resume_id = None;
                resume_previous = false;
            }
            Some(PendingRootRolloutSwitch::Fresh) => {
                *current = RootRolloutState::NotStarted;
                template.process.recovery_rollout_path = None;
                resume_id = None;
                resume_previous = false;
            }
            None => {}
        }

        crate::agent_runtime::root_recovery::select_with_rollout_id(
            &mut template.process,
            resume_previous,
            resume_id,
            Some(&scope),
            &mut current,
        )
    }

    pub(in crate::agent_runtime) async fn switch_root_rollout(
        &self,
        target_path: Option<PathBuf>,
    ) -> Result<()> {
        {
            let mut next = self
                .next_root_rollout
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *next = Some(match target_path {
                Some(path) => PendingRootRolloutSwitch::Resume(path),
                None => PendingRootRolloutSwitch::Fresh,
            });
        }
        let handle = {
            let pid = *self
                .active_root_pid
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pid.and_then(|pid| {
                self.root_runtime_handles
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&pid)
                    .cloned()
            })
        };
        if let Some(handle) = handle {
            let _ = handle.shutdown().await;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum SummaryCtlCommand {
    Edit {
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        goal: Option<String>,
        #[serde(default)]
        progress: Option<String>,
        #[serde(default)]
        verification: Option<String>,
        #[serde(default)]
        expected_revision: Option<u64>,
    },
    Delete {
        #[serde(default)]
        expected_revision: Option<u64>,
    },
    Rollback {
        #[serde(default)]
        target_revision: Option<u64>,
        #[serde(default)]
        expected_revision: Option<u64>,
    },
}

pub(super) fn read_project_summary_bytes(
    memory_dir: Option<&Path>,
    project_cwd: Option<&str>,
    ephemeral: bool,
) -> std::result::Result<Vec<u8>, ErrorCode> {
    if ephemeral {
        return serde_json::to_vec(&alan_agent_engine::ProjectContinuitySummaryView {
            exists: false,
            deleted: false,
            project_key: alan_agent_engine::derive_project_key(project_cwd),
            project_cwd: project_cwd.map(str::to_string),
            summary: None,
            markdown_recall_active: false,
            retention_note: "Project continuity summaries are disabled in ephemeral rollout mode."
                .to_string(),
        })
        .map_err(|_| ErrorCode::Io);
    }
    let Some(memory_dir) = memory_dir else {
        return Err(ErrorCode::NotFound);
    };
    let view = inspect_project_summary(memory_dir, project_cwd).map_err(map_summary_err)?;
    serde_json::to_vec(&view).map_err(|_| ErrorCode::Io)
}

pub(super) fn commit_project_summary_ctl(
    memory_dir: Option<&Path>,
    project_cwd: Option<&str>,
    ephemeral: bool,
    bytes: &[u8],
) -> std::result::Result<(), ErrorCode> {
    if ephemeral {
        return Err(ErrorCode::NoAccess);
    }
    let Some(memory_dir) = memory_dir else {
        return Err(ErrorCode::NotFound);
    };
    let text = std::str::from_utf8(bytes).map_err(|_| ErrorCode::BadRequest)?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(ErrorCode::BadRequest);
    }
    let cmd = if trimmed.starts_with('{') {
        serde_json::from_str::<SummaryCtlCommand>(trimmed).map_err(|_| ErrorCode::BadRequest)?
    } else if trimmed == "delete" {
        SummaryCtlCommand::Delete {
            expected_revision: None,
        }
    } else if trimmed == "rollback" {
        SummaryCtlCommand::Rollback {
            target_revision: None,
            expected_revision: None,
        }
    } else if let Some(rest) = trimmed.strip_prefix("rollback ") {
        let rev = rest
            .trim()
            .parse::<u64>()
            .map_err(|_| ErrorCode::BadRequest)?;
        SummaryCtlCommand::Rollback {
            target_revision: Some(rev),
            expected_revision: None,
        }
    } else if let Some(rest) = trimmed.strip_prefix("edit ") {
        SummaryCtlCommand::Edit {
            text: Some(rest.trim().to_string()),
            goal: None,
            progress: None,
            verification: None,
            expected_revision: None,
        }
    } else {
        return Err(ErrorCode::BadRequest);
    };

    match cmd {
        SummaryCtlCommand::Edit {
            text,
            goal,
            progress,
            verification,
            expected_revision,
        } => edit_project_summary(
            memory_dir,
            project_cwd,
            expected_revision,
            ProjectSummaryEdit {
                goal,
                progress,
                verification,
                raw_text: text,
            },
        )
        .map(|_| ())
        .map_err(map_summary_err),
        SummaryCtlCommand::Delete { expected_revision } => {
            delete_project_summary(memory_dir, project_cwd, expected_revision)
                .map(|_| ())
                .map_err(map_summary_err)
        }
        SummaryCtlCommand::Rollback {
            target_revision,
            expected_revision,
        } => rollback_project_summary(memory_dir, project_cwd, target_revision, expected_revision)
            .map(|_| ())
            .map_err(map_summary_err),
    }
}

fn map_summary_err(err: anyhow::Error) -> ErrorCode {
    let msg = err.to_string();
    if msg.contains("revision conflict")
        || msg.contains("requires non-empty content")
        || msg.contains("no previous summary revision")
        || msg.contains("no continuity summary exists")
        || msg.contains("not found in retained history")
    {
        ErrorCode::BadRequest
    } else if msg.contains("symlink") || msg.contains("escapes") {
        ErrorCode::NoAccess
    } else {
        ErrorCode::Io
    }
}
