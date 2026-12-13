//! Project Ledger discovery for local clients. Lives in the login namespace only:
//! a child (including an isolated Arena contender) has its own mount table.

use crate::agent_runtime::AgentRuntimeService;
use alan_agent_engine::{StreamLeaseGuard, runtime::StreamLeaseObservation};
use alan_kernel::{Pid, ProcFs, Status};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};
use uuid::Uuid;

use alan_agent_engine::{
    ProjectWorkstreamStoreRef, load_project_binding, load_project_ledger,
    runtime::{PROJECT_BINDING_VERSION, PROJECT_LEDGER_VERSION, WORKSTREAM_RECORD_VERSION},
};
use alan_ap::{ErrorCode, InProcessTransport};
use alan_kernel::Access;

use crate::{
    LocalEntryService,
    flat_fs::{FlatFileService, FlatServiceFs},
};

pub(super) fn mount(
    local_entry: &LocalEntryService,
    store: ProjectWorkstreamStoreRef,
    boot_id: Uuid,
    runtime: &Arc<AgentRuntimeService>,
    procfs: ProcFs,
) {
    let fs = FlatServiceFs::new(Arc::new(WorkCatalog {
        store,
        boot_id,
        runtime: Arc::downgrade(runtime),
        procfs,
    }));
    local_entry.mount_service(
        "/mnt/work",
        InProcessTransport::new(Arc::new(fs)),
        Access::ReadWrite,
    );
}

struct WorkCatalog {
    store: ProjectWorkstreamStoreRef,
    boot_id: Uuid,
    runtime: Weak<AgentRuntimeService>,
    procfs: ProcFs,
}

#[derive(Serialize)]
struct Catalog {
    #[serde(flatten)]
    ledger: alan_agent_engine::ProjectLedger,
    boot_id: Uuid,
    root_pid: Option<u64>,
    active: Vec<ActiveChild>,
    recent: Vec<DispatchReceipt>,
    leases: BTreeMap<String, StreamLeaseObservation>,
}

#[derive(Serialize)]
struct Dispatch {
    root_pid: u64,
    child_pid: u64,
    child_run_id: String,
    action_id: Option<String>,
    stream_name: Option<String>,
    role: String,
    started_at_ms: u64,
}

#[derive(Serialize)]
struct ActiveChild {
    #[serde(flatten)]
    dispatch: Dispatch,
    // Only a current process observation can establish a live target.
    running: Option<bool>,
}

#[derive(Serialize)]
struct DispatchReceipt {
    #[serde(flatten)]
    dispatch: Dispatch,
    state: alan_agent_engine::AsyncWorkstreamStatus,
    finished_at_ms: Option<u64>,
    rollout_ref: Option<String>,
}

impl WorkCatalog {
    fn dispatches(&self) -> Result<(Vec<ActiveChild>, Vec<DispatchReceipt>), ErrorCode> {
        let runtime = self.runtime.upgrade().ok_or(ErrorCode::Io)?;
        let mut active = Vec::new();
        let mut recent = Vec::new();
        for (root_pid, entry) in runtime.project_workstreams(&self.store) {
            let child_pid = entry.child_pid.parse().map_err(|_| ErrorCode::Io)?;
            let dispatch = Dispatch {
                root_pid,
                child_pid,
                child_run_id: entry.child_run_id,
                action_id: entry.action_id,
                stream_name: entry.stream_name,
                role: entry.role,
                started_at_ms: entry.started_at_ms,
            };
            if entry.state.is_terminal() {
                recent.push(DispatchReceipt {
                    dispatch,
                    state: entry.state,
                    finished_at_ms: entry.finished_at_ms,
                    rollout_ref: self.store.opaque_reference(entry.rollout_ref.as_deref()),
                });
            } else {
                let running = self
                    .procfs
                    .try_observe_process_lifecycle(Pid(child_pid))
                    .map(|(status, _)| status == Status::Running);
                active.push(ActiveChild { dispatch, running });
            }
        }
        Ok((active, recent))
    }
}

#[async_trait::async_trait]
impl FlatFileService for WorkCatalog {
    fn files(&self) -> &'static [(&'static str, bool)] {
        &[
            ("catalog", false),
            ("unread", false),
            ("new", true),
            ("promote", true),
        ]
    }

    async fn read(&self, name: &str) -> Result<Vec<u8>, ErrorCode> {
        if name == "promote" {
            return Ok(b"Name a completed read-only one-off child. Check the Root input result and re-read the Ledger.\n".to_vec());
        }
        if name == "new" {
            return Ok(b"New Agent v1: submit a read-only child request to this project Root. Check submission ID and dispatch receipt.\n".to_vec());
        }
        // Count digests only when explicitly requested. Process discovery
        // should not scan the Inbox on every GUI refresh.
        if name == "unread" {
            let store = self.store.clone();
            let boot = self.boot_id;
            return tokio::task::spawn_blocking(move || unread_count(&store, boot))
                .await
                .map_err(|_| ErrorCode::Io)?;
        }
        if name != "catalog" {
            return Err(ErrorCode::NotFound);
        }
        let store = self.store.clone();
        let (ledger, leases) = tokio::task::spawn_blocking(move || snapshot(&store))
            .await
            .map_err(|_| ErrorCode::Io)??;
        let (active, recent) = self.dispatches()?;
        serde_json::to_vec(&Catalog {
            ledger,
            boot_id: self.boot_id,
            root_pid: self
                .runtime
                .upgrade()
                .and_then(|runtime| runtime.project_root(&self.store).map(|(pid, _)| pid)),
            active,
            recent,
            leases,
        })
        .map_err(|_| ErrorCode::Io)
    }

    fn max_write_bytes(&self) -> usize {
        16 * 1024
    }

    async fn commit(&self, name: &str, bytes: &[u8]) -> Result<(), ErrorCode> {
        let (boot, key, root, input) = match name {
            "new" => {
                let r: alan_agent_engine::NewAgentRequest =
                    serde_json::from_slice(bytes).map_err(|_| ErrorCode::BadRequest)?;
                (
                    r.boot_id,
                    r.project_key.clone(),
                    r.root_pid,
                    r.into_submission(),
                )
            }
            "promote" => {
                let r: alan_agent_engine::PromoteAgentRequest =
                    serde_json::from_slice(bytes).map_err(|_| ErrorCode::BadRequest)?;
                (
                    r.boot_id,
                    r.project_key.clone(),
                    r.root_pid,
                    r.into_submission(),
                )
            }
            _ => return Err(ErrorCode::NoAccess),
        };
        if boot != self.boot_id || key != self.store.project_key {
            return Err(ErrorCode::NoAccess);
        }
        let input = input.map_err(|_| ErrorCode::BadRequest)?;
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || verify_binding(&store))
            .await
            .map_err(|_| ErrorCode::Io)??;
        let runtime = self.runtime.upgrade().ok_or(ErrorCode::Io)?;
        let (_, handle) = runtime
            .project_root(&self.store)
            .filter(|(pid, _)| *pid == root)
            .ok_or(ErrorCode::NoAccess)?;
        handle.submission_tx.try_send(input).map_err(|e| match e {
            tokio::sync::mpsc::error::TrySendError::Full(_) => ErrorCode::RateLimited,
            tokio::sync::mpsc::error::TrySendError::Closed(_) => ErrorCode::Io,
        })
    }
}

fn unread_count(store: &ProjectWorkstreamStoreRef, boot: Uuid) -> Result<Vec<u8>, ErrorCode> {
    verify_binding(store)?;
    let count =
        alan_agent_engine::list_unread_inbox_digests(&store.projects_root, &store.project_key)
            .map_err(|_| ErrorCode::Io)?
            .len();
    serde_json::to_vec(&serde_json::json!({
        "project_key":store.project_key,
        "boot_id":boot,
        "count":count
    }))
    .map_err(|_| ErrorCode::Io)
}

fn verify_binding(store: &ProjectWorkstreamStoreRef) -> Result<(), ErrorCode> {
    let binding = load_project_binding(&store.projects_root, &store.project_key)
        .map_err(|_| ErrorCode::Io)?
        .ok_or(ErrorCode::NoAccess)?;
    if binding.version != PROJECT_BINDING_VERSION || binding.grant_ref != store.grant_ref {
        return Err(ErrorCode::NoAccess);
    }
    Ok(())
}

fn snapshot(
    store: &ProjectWorkstreamStoreRef,
) -> Result<
    (
        alan_agent_engine::ProjectLedger,
        BTreeMap<String, StreamLeaseObservation>,
    ),
    ErrorCode,
> {
    verify_binding(store)?;
    let mut ledger =
        load_project_ledger(&store.projects_root, &store.project_key).map_err(|_| ErrorCode::Io)?;
    if ledger.version != PROJECT_LEDGER_VERSION {
        return Err(ErrorCode::Unsupported);
    }
    let mut leases = BTreeMap::new();
    for stream in &mut ledger.streams {
        if stream.version != WORKSTREAM_RECORD_VERSION {
            return Err(ErrorCode::Unsupported);
        }
        leases.insert(
            stream.name.clone(),
            StreamLeaseGuard::observe(&store.projects_root, &store.project_key, &stream.name),
        );
        // Legacy records contain Host paths and bare /proc/<pid> strings.
        // Expose equality within this project, never a path to open or a live identity.
        for reference in [
            &mut stream.last_checkpoint_ref,
            &mut stream.rollout_ref,
            &mut stream.worktree_ref,
        ] {
            *reference = store.opaque_reference(reference.as_deref());
        }
    }
    Ok((ledger, leases))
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

    #[derive(Default)]
    struct Dispatch {
        sent: bool,
        asked: bool,
    }

    #[async_trait::async_trait]
    impl alan_llm::LlmProvider for Dispatch {
        async fn generate(
            &mut self,
            req: alan_llm::GenerationRequest,
        ) -> anyhow::Result<alan_llm::GenerationResponse> {
            let child = req.messages.iter().any(|m| {
                m.role == alan_llm::MessageRole::User && m.content.contains("review docs")
            });
            let mut response = MockLlmProvider::new().generate(req).await?;
            if !self.sent {
                self.sent = true;
                response.content.clear();
                response.tool_calls.push(alan_llm::ToolCall {
                    id: Some("delegate".into()),
                    name: "spawn_subagent".into(),
                    arguments: serde_json::json!({"role":"researcher","task":"review docs","read_only":true,"background":true,"stream_name":"docs","persistence":"persistent"}),
                });
            } else if child && !self.asked {
                self.asked = true;
                response.content.clear();
                response.tool_calls.push(alan_llm::ToolCall {
                    id: Some("question".into()),
                    name: "request_user_input".into(),
                    arguments: serde_json::json!({"title":"Review","prompt":"Choose scope","questions":[{"id":"scope","label":"Scope","prompt":"Which docs?"}]}),
                });
            }
            Ok(response)
        }
        async fn generate_stream(
            &mut self,
            req: alan_llm::GenerationRequest,
        ) -> anyhow::Result<tokio::sync::mpsc::Receiver<alan_llm::StreamChunk>> {
            let response = self.generate(req.clone()).await?;
            MockLlmProvider::new()
                .with_response(response)
                .generate_stream(req)
                .await
        }
        fn provider_name(&self) -> &'static str {
            "mock"
        }
    }

    #[tokio::test]
    async fn new_agent_targets_one_project_root_and_retries_keep_the_same_child() {
        check_one_off(Case::New).await;
    }

    #[tokio::test]
    async fn one_tool_attempt_can_start_and_archive_an_independent_child() {
        check_one_off(Case::LastAttempt).await;
    }

    #[tokio::test]
    async fn promotion_requires_the_exact_completed_child_and_does_not_dispatch() {
        check_one_off(Case::Promote).await;
    }

    enum Case {
        New,
        LastAttempt,
        Promote,
    }

    async fn check_one_off(case: Case) {
        let promote = matches!(case, Case::Promote);
        let wait_for_answer = !matches!(case, Case::LastAttempt);
        let projects = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let binding = bind_project_dir(projects.path(), dir.path(), None).unwrap();
        let mut process = AgentProcessConfig::default();
        process.set_project_startup_context(Some(
            ProjectStartupContext::load_read_only(projects.path(), &binding).unwrap(),
        ));
        process.agent_config.core_config.memory.enabled = false;
        if !wait_for_answer {
            process.agent_config.core_config.task_budget.tool_calls =
                std::num::NonZeroU64::new(1).unwrap();
        }
        let storage = tempfile::tempdir().unwrap();
        if promote {
            process.store_bindings = Some(test_stores(storage.path()));
        }
        let launch = ProcessLaunchContext::root().with_descriptor(
            alan_agent_engine::AGENT_DEFINITION_DESCRIPTOR,
            alan_agent_engine::ProcessDescriptor::with_file_tree(
                "/lib/agents/root",
                alan_agent_engine::ProcessFileTree::new(Default::default()).unwrap(),
            )
            .unwrap(),
        );
        let manager = ServiceManager::boot(ServiceManagerConfig::ephemeral(
            process,
            launch,
            LlmClient::new(Dispatch {
                sent: true,
                asked: !wait_for_answer,
            }),
            ToolRegistry::new(),
        ))
        .await
        .unwrap();
        let shell = Shell::new(InProcessTransport::new(
            manager.local_entry().namespace_for_local_client(),
        ));
        let read = async || -> serde_json::Value {
            serde_json::from_slice(&shell.cat(PATH).await.unwrap()).unwrap()
        };
        let catalog = read().await;
        let id = Uuid::new_v4();
        let name = format!("agent-{}", id.simple());
        let request = serde_json::json!({"version":1,"id":id,"boot_id":manager.boot_id(),"root_pid":manager.root_pid().0,
            "project_key":binding.project_key,"role":"researcher","task":"review docs"});
        assert_eq!(catalog["root_pid"], request["root_pid"]);
        const NEW: &str = "/mnt/work/new";
        let agent = Shell::new(manager.root_namespace.clone());
        assert!(
            agent
                .write(NEW, request.to_string().as_bytes())
                .await
                .is_err()
        );
        assert!(shell.write(PATH, b"{}").await.is_err());
        for (key, bad) in [
            ("boot_id", serde_json::json!(Uuid::new_v4())),
            ("project_key", serde_json::json!("another")),
            ("root_pid", serde_json::json!(999999)),
            ("host_mounts", serde_json::json!([])),
        ] {
            let mut stale = request.clone();
            stale[key] = bad;
            assert!(
                shell
                    .write(NEW, stale.to_string().as_bytes())
                    .await
                    .is_err(),
                "{key}"
            );
        }
        assert_eq!(read().await["streams"], serde_json::json!([]));
        let submit = async || {
            shell
                .write(NEW, request.to_string().as_bytes())
                .await
                .unwrap()
        };
        submit().await;
        submit().await;
        let mut last = read().await;
        let wait = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            if wait_for_answer {
                loop {
                    last = read().await;
                    if let Some(pid) = last["active"][0]["child_pid"].as_u64() {
                        let path = format!("/agent/{pid}/requests");
                        if let Some(req) = shell
                            .ls(&path)
                            .await
                            .unwrap_or_default()
                            .iter()
                            .find(|s| s.starts_with('r'))
                        {
                            assert_eq!(last["active"][0]["stream_name"], name);
                            assert_eq!(last["active"].as_array().unwrap().len(), 1);
                            assert_eq!(last["streams"][0]["write_mode"], "read_only");
                            submit().await;
                            shell
                                .write(&format!("{path}/{req}/response"), br#"{"scope":"README"}"#)
                                .await
                                .unwrap();
                            break;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                }
            }
            loop {
                last = read().await;
                if last["active"] == serde_json::json!([])
                    && last["streams"][0]["state"] == "archived"
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            }
        })
        .await;
        assert!(wait.is_ok(), "{last}");
        let events =
            String::from_utf8(shell.cat("/agent/root/machine/ui/events").await.unwrap()).unwrap();
        let completed: Vec<_> = events
            .lines()
            .filter_map(|line| serde_json::from_str::<alan_agent_protocol::UiEvent>(line).ok())
            .filter_map(|event| match event {
                alan_agent_protocol::UiEvent::InputCompleted {
                    submission_ids,
                    status,
                    ..
                } if submission_ids.contains(&id.to_string()) => Some(status),
                _ => None,
            })
            .collect();
        assert_eq!(
            completed,
            [alan_agent_protocol::UiInputStatus::Completed],
            "{events}"
        );
        assert_eq!(last["streams"].as_array().unwrap().len(), 1);
        if promote {
            use alan_agent_protocol::{UiEvent, UiInputStatus};
            use serde_json::json;
            const KEEP: &str = "/mnt/work/promote";
            let child = &last["recent"][0];
            let keep = json!({
                "version":1,"id":Uuid::new_v4(),"boot_id":manager.boot_id(),"root_pid":manager.root_pid().0,
                "project_key":binding.project_key,"stream_name":name,
                "child_run_id":child["child_run_id"],"child_pid":child["child_pid"],
                "action_id":child["action_id"],"rollout_ref":child["rollout_ref"],"display_name":"Docs review"
            });
            assert!(
                agent
                    .write(KEEP, keep.to_string().as_bytes())
                    .await
                    .is_err()
            );
            for (key, bad) in [
                ("boot_id", json!(Uuid::new_v4())),
                ("display_name", json!("  ")),
                ("write_mode", json!("shared_queue")),
            ] {
                let mut stale = keep.clone();
                stale[key] = bad;
                assert!(
                    shell
                        .write(KEEP, stale.to_string().as_bytes())
                        .await
                        .is_err()
                );
            }
            let run = async |r: serde_json::Value| {
                shell.write(KEEP, r.to_string().as_bytes()).await.unwrap();
                let id = r["id"].as_str().unwrap().to_string();
                tokio::time::timeout(std::time::Duration::from_secs(8), async {
                    loop {
                        let events = shell.cat("/agent/root/machine/ui/events").await.unwrap();
                        for line in events.split(|b| *b == b'\n') {
                            if let Ok(UiEvent::InputCompleted {
                                submission_ids,
                                status,
                                ..
                            }) = serde_json::from_slice(line)
                                && submission_ids.contains(&id)
                            {
                                return status;
                            }
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                })
                .await
                .unwrap()
            };
            for (key, bad) in [
                ("child_run_id", json!(Uuid::new_v4())),
                ("action_id", json!("a77")),
                ("rollout_ref", json!(format!("sha256:{}", "a".repeat(64)))),
            ] {
                let mut stale = keep.clone();
                stale[key] = bad;
                stale["id"] = json!(Uuid::new_v4());
                assert_eq!(run(stale).await, UiInputStatus::Failed);
                assert_eq!(read().await["streams"], last["streams"]);
            }
            let file = alan_agent_engine::load_workstream_record(
                projects.path(),
                &binding.project_key,
                &name,
            )
            .unwrap()
            .unwrap()
            .last_checkpoint_ref
            .unwrap();
            assert!(std::path::Path::new(&file).starts_with(storage.path()));
            let original = std::fs::read(&file).unwrap();
            std::fs::write(&file, b"changed").unwrap();
            let mut changed = keep.clone();
            changed["id"] = json!(Uuid::new_v4());
            assert_eq!(run(changed).await, UiInputStatus::Failed);
            assert_eq!(read().await["streams"], last["streams"]);
            std::fs::write(&file, original).unwrap();
            assert_eq!(run(keep.clone()).await, UiInputStatus::Completed);
            assert_eq!(run(keep).await, UiInputStatus::Completed);
            let current = read().await;
            assert_eq!(current["recent"], last["recent"]);
            assert_eq!(current["active"], json!([]));
            assert_eq!(current["streams"].as_array().unwrap().len(), 1);
            let row = &current["streams"][0];
            assert_eq!(row["display_name"], "Docs review");
            assert_eq!(row["persistence"], "persistent");
            assert_eq!(row["state"], "idle");
            for k in [
                "name",
                "scope",
                "write_mode",
                "last_checkpoint_ref",
                "rollout_ref",
                "checkpoint_evidence",
            ] {
                assert_eq!(row[k], last["streams"][0][k], "{k}");
            }
        } else {
            // No recorder was configured here. A PID is never a rollout.
            assert!(last["streams"][0]["last_checkpoint_ref"].is_null());
            assert!(last["streams"][0]["rollout_ref"].is_null());
        }
        manager.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn dispatch_is_addressable_only_while_registered_in_this_boot() {
        check_dispatch(true).await;
    }

    #[tokio::test]
    async fn failed_child_start_does_not_leave_a_live_target() {
        check_dispatch(false).await;
    }

    fn test_stores(path: &std::path::Path) -> alan_agent_engine::AgentRuntimeStoreBindings {
        let stores = alan_agent_engine::AgentRuntimeStoreBindings {
            rollouts: path.join("rollouts"),
            metadata: path.join("metadata"),
            checkpoints: path.join("checkpoints"),
            cache: path.join("cache"),
            tmp: path.join("tmp"),
        };
        std::fs::create_dir_all(&stores.tmp).unwrap();
        stores
    }

    async fn check_dispatch(with_definition: bool) {
        let projects = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let binding = bind_project_dir(projects.path(), dir.path(), None).unwrap();
        let context = ProjectStartupContext::load_read_only(projects.path(), &binding).unwrap();
        let mut process = AgentProcessConfig::default();
        process.set_project_startup_context(Some(context));
        process.agent_config.core_config.memory.enabled = false;
        let mut launch = ProcessLaunchContext::root();
        let storage = tempfile::tempdir().unwrap();
        if with_definition {
            let stores = test_stores(storage.path());
            process.store_bindings = Some(stores);
            launch = launch.with_descriptor(
                alan_agent_engine::AGENT_DEFINITION_DESCRIPTOR,
                alan_agent_engine::ProcessDescriptor::with_file_tree(
                    "/lib/agents/root",
                    alan_agent_engine::ProcessFileTree::new(Default::default()).unwrap(),
                )
                .unwrap(),
            );
        }
        let config = ServiceManagerConfig::ephemeral(
            process,
            launch,
            LlmClient::new(Dispatch::default()),
            ToolRegistry::new(),
        );
        let manager = ServiceManager::boot(config).await.unwrap();
        let shell = Shell::new(InProcessTransport::new(
            manager.local_entry().namespace_for_local_client(),
        ));
        shell
            .write("/agent/root/io/input", b"delegate")
            .await
            .unwrap();
        let mut seen = None;
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let observed: serde_json::Value =
                    serde_json::from_slice(&shell.cat(PATH).await.unwrap()).unwrap();
                let active = observed["active"].as_array().unwrap();
                if !with_definition
                    && active.is_empty()
                    && observed["streams"][0]["state"] == "paused_error"
                {
                    assert_eq!(observed["streams"][0]["name"], "docs");
                    return;
                }
                if let Some(child) = active.first() {
                    if seen.is_none() && child["running"] == true {
                        assert_eq!(observed["boot_id"], manager.boot_id().to_string());
                        assert_eq!(child["stream_name"], "docs");
                        assert!(child["action_id"].is_string());
                        assert_ne!(child["child_pid"], child["root_pid"]);
                        assert!(!child["child_run_id"].as_str().unwrap().is_empty());
                        let pid = child["child_pid"].as_u64().unwrap();
                        assert!(shell.cat(&format!("/proc/{pid}/status")).await.is_ok());
                        let requests = format!("/agent/{pid}/requests");
                        let pending = shell.ls(&requests).await.unwrap_or_default();
                        if let Some(request) = pending
                            .iter()
                            .find(|id| !matches!(id.as_str(), "" | "events" | "clone"))
                        {
                            let path = format!("{requests}/{request}");
                            assert_eq!(
                                shell.cat(&format!("{path}/kind")).await.unwrap(),
                                b"structured_input"
                            );
                            assert_eq!(observed["leases"]["docs"]["state"], "held");
                            assert_eq!(observed["leases"]["docs"]["holder_hint"], "interactive");
                            let conflict = alan_agent_engine::archive_workstream_with_lease(
                                projects.path(),
                                &binding.project_key,
                                "docs",
                                None,
                            )
                            .unwrap_err();
                            assert!(
                                conflict.to_string().contains("locked by Interactive"),
                                "{conflict}"
                            );
                            shell
                                .write(&format!("{path}/response"), br#"{"scope":"README"}"#)
                                .await
                                .unwrap();
                            seen = Some(child.clone());
                        }
                    }
                } else if with_definition
                    && let Some(prior) = &seen
                    && observed["streams"][0]["state"] == "idle"
                {
                    assert_eq!(observed["streams"][0]["name"], "docs");
                    assert!(observed["streams"][0]["rollout_ref"].is_string());
                    let recent = observed["recent"].as_array().unwrap();
                    assert_eq!(recent.len(), 1);
                    let receipt = &recent[0];
                    for key in [
                        "root_pid",
                        "child_pid",
                        "action_id",
                        "child_run_id",
                        "stream_name",
                    ] {
                        assert_eq!(receipt[key], prior[key], "{key}");
                    }
                    assert_eq!(receipt["state"], "completed");
                    assert_eq!(
                        receipt["rollout_ref"],
                        observed["streams"][0]["rollout_ref"]
                    );
                    assert!(receipt["finished_at_ms"].is_u64());
                    for key in [
                        "summary",
                        "worktree_ref",
                        "merge_handoff",
                        "running",
                        "agent_path",
                    ] {
                        assert!(receipt.get(key).is_none());
                    }
                    alan_agent_engine::archive_workstream_with_lease(
                        projects.path(),
                        &binding.project_key,
                        "docs",
                        None,
                    )
                    .unwrap();
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        manager.shutdown().await.unwrap();
    }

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
    async fn cron_and_client_contend_across_processes() {
        use alan_agent_engine::{
            CronStreamExecutionSpec, CronStreamPrepareResult, StreamLeaseAcquireResult,
            StreamLeaseHolderKind, prepare_stateful_cron_stream_run,
        };
        use std::{
            process::{Command, Stdio},
            time::Duration,
        };
        const FIXTURE: &str = "ALAN_CATALOG_CRON_FIXTURE";
        if let Some(dir) = std::env::var_os(FIXTURE) {
            let spec = CronStreamExecutionSpec {
                workflow_id: "daily".into(),
                project_key: std::env::var("ALAN_CATALOG_CRON_KEY").unwrap(),
                stream_name: "docs".into(),
                scope: None,
                max_consecutive_failures: 2,
                compaction_threshold_tokens: None,
                per_run_budget_usd: None,
            };
            let CronStreamPrepareResult::Ready { lease, .. } = prepare_stateful_cron_stream_run(
                std::path::Path::new(&dir),
                &spec,
                "run-one",
                "evidence",
                || Ok(()),
            )
            .await
            .unwrap() else {
                panic!("missing Cron lease")
            };
            std::io::stdin().read_line(&mut String::new()).unwrap();
            // Simulate leaving without a completion record.
            drop(lease);
            return;
        }

        let projects = tempfile::tempdir().unwrap();
        let root = projects.path();
        let repo = tempfile::tempdir().unwrap();
        let binding = bind_project_dir(root, repo.path(), None).unwrap();
        let manager = boot(
            Some(ProjectStartupContext::load_read_only(root, &binding).unwrap()),
            false,
        )
        .await;
        let shell = Shell::new(InProcessTransport::new(
            manager.local_entry().namespace_for_local_client(),
        ));
        let mut cron = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "runtime::work_catalog::tests::cron_and_client_contend_across_processes",
            ])
            .env(FIXTURE, root)
            .env("ALAN_CATALOG_CRON_KEY", &binding.project_key)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let observed = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let catalog: serde_json::Value =
                    serde_json::from_slice(&shell.cat(PATH).await.unwrap()).unwrap();
                if catalog["leases"]["docs"]["holder_hint"] == "cron" {
                    break catalog;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        let acquire = || {
            StreamLeaseGuard::try_acquire(
                root,
                &binding.project_key,
                "docs",
                StreamLeaseHolderKind::Interactive,
                None,
            )
            .unwrap()
        };
        let attempt = acquire();
        drop(cron.stdin.take());
        assert!(cron.wait().unwrap().success());
        assert_eq!(observed.unwrap()["leases"]["docs"]["state"], "held");
        assert!(matches!(
            attempt,
            StreamLeaseAcquireResult::Contention { .. }
        ));
        let after: serde_json::Value =
            serde_json::from_slice(&shell.cat(PATH).await.unwrap()).unwrap();
        assert_eq!(after["streams"][0]["state"], "running");
        assert_eq!(after["leases"]["docs"]["state"], "available");
        assert_eq!(after["active"], serde_json::json!([]));
        assert!(matches!(acquire(), StreamLeaseAcquireResult::Acquired(_)));
        manager.shutdown().await.unwrap();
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
        const UNREAD: &str = "/mnt/work/unread";
        assert_eq!(agent.cat(UNREAD).await, Err(ErrorCode::NotFound));
        for key in [&other.project_key, &first.project_key] {
            alan_agent_engine::write_inbox_digest(
                root,
                key,
                alan_agent_engine::InboxDigestEntry::new(
                    "private-run",
                    "private-workflow",
                    None,
                    alan_agent_engine::InboxDigestStatus::Warning,
                    "private summary",
                    "/private/result",
                ),
            )
            .unwrap();
        }
        let count: serde_json::Value =
            serde_json::from_slice(&shell.cat(UNREAD).await.unwrap()).unwrap();
        assert_eq!(
            count,
            serde_json::json!({"project_key":first.project_key,"boot_id":manager.boot_id(),"count":1})
        );
        assert_eq!(shell.write(UNREAD, b"{}").await, Err(ErrorCode::NoAccess));
        assert!(empty.streams.is_empty());
        assert!(
            !alan_agent_engine::ledger_path(root, &first.project_key)
                .unwrap()
                .exists()
        );

        upsert_workstream(root, &first.project_key, record.clone()).unwrap();
        let bytes = shell.cat(PATH).await.unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("/private/"));
        let catalog: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(catalog["boot_id"], manager.boot_id().to_string());
        assert_eq!(catalog["active"], serde_json::json!([]));
        assert_eq!(catalog["leases"]["one"]["state"], "available");
        let lease = StreamLeaseGuard::try_acquire(
            root,
            &first.project_key,
            "one",
            alan_agent_engine::StreamLeaseHolderKind::Cron,
            Some("private-workflow"),
        )
        .unwrap();
        let held: serde_json::Value =
            serde_json::from_slice(&shell.cat(PATH).await.unwrap()).unwrap();
        assert_eq!(
            held["leases"]["one"],
            serde_json::json!({"state":"held","holder_hint":"cron"})
        );
        drop(lease);
        let after: serde_json::Value =
            serde_json::from_slice(&shell.cat(PATH).await.unwrap()).unwrap();
        assert_eq!(after["leases"]["one"]["state"], "available");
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
        assert_eq!(shell.cat(UNREAD).await, Err(ErrorCode::NoAccess));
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
