use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use alan_agentfs::{AgentActorView, AgentRootFs};
use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat};
use alan_kernel::{Access, Credentials, LiveNamespace, MountFs, Pid, ProcFs};
use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::{process_runner::SystemProcessRunner, process_spawn::spawn_process};

const SHELL_EXECUTABLE: &str = "/bin/alan-shell";
const MAX_CTL_BYTES: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryStatus {
    Ready,
    Drained,
}

struct Entry {
    pid: Pid,
    status: EntryStatus,
    namespace: LiveNamespace,
}

struct State {
    service_pid: Option<Pid>,
    next_id: u64,
    entries: BTreeMap<String, Entry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Node {
    Root,
    Clone,
    Entry(String),
    Status(String),
    Process(String),
    Handoff(String),
    Ctl(String),
}

struct FidState {
    node: Node,
    mode: Option<OpenMode>,
    clone_name: Option<String>,
    allocating: Option<Fid>,
    document: alan_ap::Document,
}

/// Creates ordinary Shell Processes from the fixed Login Namespace Template.
#[derive(Clone)]
pub struct LocalEntryService {
    procfs: ProcFs,
    agent_root: Option<Arc<AgentRootFs>>,
    login_namespace: LiveNamespace,
    state: Arc<Mutex<State>>,
    fids: Arc<Mutex<HashMap<Fid, FidState>>>,
}

impl LocalEntryService {
    pub fn new(procfs: ProcFs, system_namespace: LiveNamespace) -> Arc<Self> {
        Arc::new(Self {
            procfs,
            agent_root: None,
            login_namespace: LiveNamespace::new(system_namespace.snapshot().child()),
            state: Arc::new(Mutex::new(State {
                service_pid: None,
                next_id: 1,
                entries: BTreeMap::new(),
            })),
            fids: Arc::default(),
        })
    }

    /// Build a Local Entry Service whose local clients and Shell Processes
    /// mount `/agent` through [`AgentActorView::Client`].
    pub fn new_with_agent_root(
        procfs: ProcFs,
        system_namespace: LiveNamespace,
        agent_root: Arc<AgentRootFs>,
    ) -> Arc<Self> {
        let login_namespace = LiveNamespace::new(system_namespace.snapshot().child());
        login_namespace.replace_mount(
            "/agent",
            alan_ap::InProcessTransport::new(agent_root.actor_view(AgentActorView::Client)),
            Access::ReadWrite,
        );
        Arc::new(Self {
            procfs,
            agent_root: Some(agent_root),
            login_namespace,
            state: Arc::new(Mutex::new(State {
                service_pid: None,
                next_id: 1,
                entries: BTreeMap::new(),
            })),
            fids: Arc::default(),
        })
    }

    pub async fn set_service_pid(&self, pid: Pid) -> Result<(), ErrorCode> {
        self.state.lock().await.service_pid = Some(pid);
        Ok(())
    }

    /// Mount an active service subtree (such as `/mnt/<service-id>`) into the login namespace
    /// so Shell Processes and local clients (such as TUI `/issue` Tier 1) observe it.
    pub(crate) fn mount_service(
        &self,
        mount_path: &str,
        transport: alan_ap::InProcessTransport,
        access: Access,
    ) {
        self.login_namespace
            .replace_mount(mount_path, transport, access);
    }

    /// Clone the host's live Login Namespace Template (read/observe handle).
    pub fn login_namespace(&self) -> LiveNamespace {
        self.login_namespace.clone()
    }

    pub(crate) fn agent_root(&self) -> Option<Arc<AgentRootFs>> {
        self.agent_root.clone()
    }

    /// Returns a local-client namespace without allocating a Shell Process.
    /// `/proc` is read-only because this client has no Process parent for clones,
    /// and `/agent` is projected through [`AgentActorView::Client`].
    pub fn namespace_for_local_client(&self) -> Arc<MountFs> {
        let namespace = LiveNamespace::new(self.login_namespace.snapshot().child());
        if let Some(agent_root) = &self.agent_root {
            namespace.replace_mount(
                "/agent",
                alan_ap::InProcessTransport::new(agent_root.actor_view(AgentActorView::Client)),
                Access::ReadWrite,
            );
        }
        // No /proc/self or writable clone exists for a processless client.
        // A live spawner here would keep its own mount table alive after disconnect.
        namespace.replace_mount(
            "/proc",
            alan_ap::InProcessTransport::new(Arc::new(self.procfs.for_spawner(
                None,
                alan_kernel::Namespace::new(),
                Credentials::user("alan"),
            ))),
            Access::ReadOnly,
        );
        Arc::new(MountFs::from_live_namespace(namespace))
    }

    /// Project read-only mounts and bind automation to the selected Agent.
    pub async fn namespace_for_automation(
        &self,
        process: &str,
        initial: bool,
    ) -> Result<(Arc<MountFs>, Arc<()>), ErrorCode> {
        let root = self.agent_root.as_ref().ok_or(ErrorCode::NotFound)?;
        let base = self.login_namespace.snapshot();
        let mounts = base.describe();
        let mut ns = base
            .project_mounts(
                mounts
                    .iter()
                    .map(|(path, _)| (path.as_str(), path.as_str(), Access::ReadOnly)),
            )
            .map_err(|_| ErrorCode::NoAccess)?;
        let (view, connection) = root.automation_view(process, initial).await?;
        if process != "root" {
            // The login namespace carries Root's store, host-wide grants, and the human
            // multi-domain browser. A scoped attachment may read only its Process's own
            // Memory Store and Host Mount grant view.
            let memory = alan_agent_engine::MEMORY_STORE_MOUNT;
            for (path, _) in mounts {
                let mount = std::path::Path::new(&path);
                if mount.starts_with(memory)
                    || mount.starts_with("/mnt/mem")
                    || mount.starts_with("/mnt/work")
                    || mount.starts_with("/mnt/host-mount")
                {
                    ns.unmount(&path);
                }
            }
            let pid = Pid::new(process.parse().map_err(|_| ErrorCode::NotFound)?);
            if let Some(target) = self.procfs.live_namespace(pid).await {
                let target_snapshot = target.snapshot();
                if let Ok(store) = target_snapshot.project_mounts([("/", memory, Access::ReadOnly)])
                {
                    ns.mount(
                        memory,
                        alan_ap::InProcessTransport::new(Arc::new(MountFs::new(store))),
                        Access::ReadOnly,
                    );
                }
                if let Ok(host_mount) =
                    target_snapshot.project_mounts([("/", "/mnt/host-mount", Access::ReadOnly)])
                {
                    ns.mount(
                        "/mnt/host-mount",
                        alan_ap::InProcessTransport::new(Arc::new(MountFs::new(host_mount))),
                        Access::ReadOnly,
                    );
                }
            }
        }
        ns.unmount("/agent");
        ns.mount(
            "/agent",
            alan_ap::InProcessTransport::new(view),
            Access::ReadWrite,
        );
        Ok((Arc::new(MountFs::new(ns)), connection))
    }

    pub async fn handoff(&self, entry_id: &str) -> Option<(Pid, Arc<MountFs>)> {
        let state = self.state.lock().await;
        let entry = state.entries.get(entry_id)?;
        (entry.status == EntryStatus::Ready).then(|| {
            (
                entry.pid,
                Arc::new(MountFs::from_live_namespace(entry.namespace.clone())),
            )
        })
    }

    pub async fn create_and_handoff(&self) -> Result<(String, Pid, Arc<MountFs>), ErrorCode> {
        let entry_id = self.allocate_entry().await?;
        let (pid, namespace) = self.handoff(&entry_id).await.ok_or(ErrorCode::Io)?;
        Ok((entry_id, pid, namespace))
    }

    pub async fn drain_entry(&self, entry_id: &str) -> Result<(), ErrorCode> {
        self.drain(entry_id).await
    }

    async fn allocate_entry(&self) -> Result<String, ErrorCode> {
        let (service_pid, id) = {
            let mut state = self.state.lock().await;
            let service_pid = state.service_pid.ok_or(ErrorCode::Io)?;
            let id = format!("entry-{}", state.next_id);
            state.next_id += 1;
            (service_pid, id)
        };
        let namespace = LiveNamespace::new(self.login_namespace.snapshot().child());
        if let Some(agent_root) = &self.agent_root {
            namespace.replace_mount(
                "/agent",
                alan_ap::InProcessTransport::new(agent_root.actor_view(AgentActorView::Client)),
                Access::ReadWrite,
            );
        }
        let pid = spawn_process(
            &self.procfs,
            Some(service_pid),
            namespace.clone(),
            Credentials::user("alan"),
            SHELL_EXECUTABLE,
        )
        .await
        .map_err(|_| ErrorCode::Io)?;
        self.procfs
            .bind_live_namespace(pid, namespace.clone())
            .await;
        let command_procfs = self
            .procfs
            .clone()
            .with_runner(Arc::new(SystemProcessRunner::new(None, None)));
        namespace.replace_mount(
            "/proc",
            alan_ap::InProcessTransport::new(Arc::new(command_procfs.for_live_spawner(
                Some(pid),
                namespace.clone(),
                Credentials::user("alan"),
            ))),
            Access::ReadWrite,
        );
        self.state.lock().await.entries.insert(
            id.clone(),
            Entry {
                pid,
                status: EntryStatus::Ready,
                namespace,
            },
        );
        Ok(id)
    }

    async fn node_of(&self, fid: Fid) -> Result<Node, ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(Node::Root);
        }
        self.fids
            .lock()
            .await
            .get(&fid)
            .map(|state| state.node.clone())
            .ok_or(ErrorCode::NotFound)
    }

    async fn child(&self, node: &Node, name: &str) -> Result<Node, ErrorCode> {
        match node {
            Node::Root if name == "clone" => Ok(Node::Clone),
            Node::Root if self.state.lock().await.entries.contains_key(name) => {
                Ok(Node::Entry(name.to_string()))
            }
            Node::Root => Err(ErrorCode::NotFound),
            Node::Entry(id) => match name {
                "status" => Ok(Node::Status(id.clone())),
                "process" => Ok(Node::Process(id.clone())),
                "handoff" => Ok(Node::Handoff(id.clone())),
                "ctl" => Ok(Node::Ctl(id.clone())),
                _ => Err(ErrorCode::NotFound),
            },
            _ => Err(ErrorCode::NotDirectory),
        }
    }

    async fn bytes(&self, node: &Node, clone_name: Option<&str>) -> Result<Vec<u8>, ErrorCode> {
        if let Node::Clone = node
            && let Some(name) = clone_name
        {
            return Ok(name.as_bytes().to_vec());
        }
        let state = self.state.lock().await;
        let bytes = match node {
            Node::Root => std::iter::once("clone".to_string())
                .chain(state.entries.keys().cloned())
                .collect::<Vec<_>>()
                .join("\n")
                .into_bytes(),
            Node::Clone => b"open to create an entry\n".to_vec(),
            Node::Entry(_) => b"status\nprocess\nhandoff\nctl".to_vec(),
            Node::Status(id) => match state.entries.get(id).ok_or(ErrorCode::NotFound)?.status {
                EntryStatus::Ready => b"ready\n".to_vec(),
                EntryStatus::Drained => b"drained\n".to_vec(),
            },
            Node::Process(id) => format!(
                "{}\n",
                state
                    .entries
                    .get(id)
                    .ok_or(ErrorCode::NotFound)?
                    .pid
                    .as_u64()
            )
            .into_bytes(),
            Node::Handoff(id) => format!(
                "process:{}\n",
                state
                    .entries
                    .get(id)
                    .ok_or(ErrorCode::NotFound)?
                    .pid
                    .as_u64()
            )
            .into_bytes(),
            Node::Ctl(_) => b"drain\n".to_vec(),
        };
        Ok(bytes)
    }

    async fn abandon_entry(&self, id: &str) {
        let entry = self.state.lock().await.entries.remove(id);
        if let Some(entry) = entry
            && entry.status == EntryStatus::Ready
        {
            self.procfs.record_exit(entry.pid, 0).await;
        }
    }

    async fn drain(&self, entry_id: &str) -> Result<(), ErrorCode> {
        let pid = {
            let mut state = self.state.lock().await;
            let entry = state.entries.get_mut(entry_id).ok_or(ErrorCode::NotFound)?;
            if entry.status == EntryStatus::Drained {
                return Err(ErrorCode::BadRequest);
            }
            entry.status = EntryStatus::Drained;
            entry.pid
        };
        self.procfs.record_exit(pid, 0).await;
        Ok(())
    }
}

#[async_trait]
impl FileServer for LocalEntryService {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let fids = self.fids.lock().await;
        if newfid == Fid::ROOT || fids.contains_key(&newfid) {
            return Err(ErrorCode::BadRequest);
        }
        let mut node = if fid == Fid::ROOT {
            Node::Root
        } else {
            fids.get(&fid)
                .map(|state| state.node.clone())
                .ok_or(ErrorCode::NotFound)?
        };
        drop(fids);
        for name in names {
            node = self.child(&node, name).await?;
        }
        let qid = qid(&node);
        let mut fids = self.fids.lock().await;
        if fids.contains_key(&newfid) {
            return Err(ErrorCode::BadRequest);
        }
        fids.insert(
            newfid,
            FidState {
                node,
                mode: None,
                clone_name: None,
                allocating: None,
                document: Default::default(),
            },
        );
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if fid == Fid::ROOT {
            return if mode == OpenMode::Read {
                Ok(qid(&Node::Root))
            } else {
                Err(ErrorCode::NoAccess)
            };
        }
        let ticket = {
            let mut fids = self.fids.lock().await;
            let state = fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
            let allowed = match state.node {
                Node::Ctl(_) => matches!(mode, OpenMode::Read | OpenMode::Write),
                _ => mode == OpenMode::Read,
            };
            if !allowed {
                return Err(ErrorCode::NoAccess);
            }
            if state.mode.is_some() || state.allocating.is_some() {
                return Err(ErrorCode::BadRequest);
            }
            if state.node != Node::Clone {
                state.mode = Some(mode);
                return Ok(qid(&state.node));
            }
            *state.allocating.insert(Fid::fresh())
        };
        // Keep responsibility for a spawned shell across caller cancellation.
        // A late completion must never publish into a reused fid number.
        let service = self.clone();
        tokio::spawn(async move {
            let allocation = service.allocate_entry().await;
            let mut fids = service.fids.lock().await;
            if let Some(state) = fids.get_mut(&fid).filter(|s| s.allocating == Some(ticket)) {
                state.allocating = None;
                state.clone_name = Some(allocation?);
                state.mode = Some(mode);
                return Ok(qid(&state.node));
            }
            drop(fids);
            if let Ok(id) = allocation {
                service.abandon_entry(&id).await;
            }
            Err(ErrorCode::NotFound)
        })
        .await
        .map_err(|_| ErrorCode::Io)?
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let (node, clone_name) = if fid == Fid::ROOT {
            (Node::Root, None)
        } else {
            let fids = self.fids.lock().await;
            let state = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            if state.mode != Some(OpenMode::Read) {
                return Err(ErrorCode::NoAccess);
            }
            (state.node.clone(), state.clone_name.clone())
        };
        let bytes = self.bytes(&node, clone_name.as_deref()).await?;
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        let end = start.saturating_add(count as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        let mut fids = self.fids.lock().await;
        let state = fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
        if !matches!(state.node, Node::Ctl(_)) || state.mode != Some(OpenMode::Write) {
            return Err(ErrorCode::NoAccess);
        }
        state.document.write(offset, data, MAX_CTL_BYTES)
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let node = self.node_of(fid).await?;
        let length = self.bytes(&node, None).await?.len() as u64;
        Ok(Stat {
            name: String::new(),
            qid: qid(&node),
            length,
            executable: false,
            writable: matches!(node, Node::Ctl(_)),
        })
    }

    async fn create(
        &self,
        _fid: Fid,
        _newfid: Fid,
        _name: &str,
        _kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        if let Some(state) = crate::flat_fs::take_control_fid(&self.fids, fid).await?
            && let Some(id) = state.clone_name
        {
            self.abandon_entry(&id).await;
        }
        Ok(())
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        let Some(state) = crate::flat_fs::take_control_fid(&self.fids, fid).await? else {
            return Ok(());
        };
        if let Node::Ctl(entry_id) = state.node
            && let Some(bytes) = state.document.finish()?
        {
            if std::str::from_utf8(&bytes)
                .map_err(|_| ErrorCode::BadRequest)?
                .trim()
                != "drain"
            {
                return Err(ErrorCode::BadRequest);
            }
            self.drain(&entry_id).await?;
        }
        Ok(())
    }
}

fn qid(node: &Node) -> Qid {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    node.hash(&mut hasher);
    Qid {
        kind: match node {
            Node::Root | Node::Entry(_) => FileKind::Dir,
            Node::Clone => FileKind::Clone,
            _ => FileKind::File,
        },
        version: 0,
        path: hasher.finish(),
    }
}

#[cfg(test)]
#[path = "local_entry/automation_tests.rs"]
mod automation_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use alan_ap::{InProcessTransport, Request, Response};
    use alan_kernel::{Namespace, Status};
    use alan_shell::Shell;

    #[tokio::test]
    async fn local_client_releases_its_mounts_after_disconnect() {
        let service = LocalEntryService::new(ProcFs::new(), LiveNamespace::new(Namespace::new()));
        let mount = Arc::new(alan_ap::reference::MemFs::empty());
        let lifetime = Arc::downgrade(&mount);
        service.mount_service(
            "/mnt/test",
            InProcessTransport::new(mount),
            Access::ReadOnly,
        );

        let client = service.namespace_for_local_client();
        service.login_namespace().unmount("/mnt/test");
        let shell = Shell::new(InProcessTransport::new(client));
        assert!(shell.ls("/mnt/test").await.is_ok());
        assert_eq!(shell.ls("/proc").await.unwrap(), ["clone"]);
        assert_eq!(
            shell.write("/proc/clone", b"spawn").await,
            Err(ErrorCode::NoAccess)
        );
        drop(shell);
        assert!(
            lifetime.upgrade().is_none(),
            "disconnected client retained its mount"
        );
    }

    #[tokio::test]
    async fn shell_is_child_of_entry_service_and_drain_keeps_agent_child() {
        let procfs = ProcFs::new();
        let mut namespace = Namespace::new();
        namespace.mount(
            "/proc",
            InProcessTransport::new(Arc::new(procfs.for_spawner(
                None,
                Namespace::new(),
                Credentials::system(),
            ))),
            Access::ReadWrite,
        );
        for executable in [
            "/bin/local-entry-service",
            SHELL_EXECUTABLE,
            "/bin/alan-agent",
        ] {
            namespace.mount(
                executable,
                InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
                Access::ReadOnly,
            );
        }
        let system = LiveNamespace::new(namespace);
        let service_pid = spawn_process(
            &procfs,
            None,
            system.clone(),
            Credentials::system(),
            "/bin/local-entry-service",
        )
        .await
        .unwrap();
        let service = LocalEntryService::new(procfs.clone(), system);
        service.set_service_pid(service_pid).await.unwrap();
        let service_transport = InProcessTransport::new(service.clone());
        service_transport
            .call(Request::Walk {
                fid: Fid::ROOT,
                newfid: Fid::new(90),
                names: vec!["clone".to_string()],
            })
            .await
            .unwrap();
        service_transport
            .call(Request::Open {
                fid: Fid::new(90),
                mode: OpenMode::Read,
            })
            .await
            .unwrap();
        assert_eq!(
            service.open(Fid::new(90), OpenMode::Read).await,
            Err(ErrorCode::BadRequest)
        );
        assert_eq!(service.state.lock().await.entries.len(), 1);
        let extra = Fid::fresh();
        service
            .walk(Fid::ROOT, extra, &["clone".into()])
            .await
            .unwrap();
        service.open(extra, OpenMode::Read).await.unwrap();
        let abandoned = String::from_utf8(service.read(extra, 0, 64).await.unwrap()).unwrap();
        service.discard(extra).await.unwrap();
        assert!(service.handoff(&abandoned).await.is_none());
        assert_eq!(service.state.lock().await.entries.len(), 1);
        let Response::Read { data } = service_transport
            .call(Request::Read {
                fid: Fid::new(90),
                offset: 0,
                count: 64,
            })
            .await
            .unwrap()
        else {
            panic!("clone read response");
        };
        let entry_id = String::from_utf8(data).unwrap();
        service_transport
            .call(Request::Clunk { fid: Fid::new(90) })
            .await
            .unwrap();
        let shell = Shell::new(service_transport);
        let (shell_pid, shell_fs) = service.handoff(&entry_id).await.unwrap();
        let process_shell = Shell::new(InProcessTransport::new(shell_fs));
        assert_eq!(
            String::from_utf8(
                process_shell
                    .cat(&format!("/proc/{}/parent", shell_pid.as_u64()))
                    .await
                    .unwrap()
            )
            .unwrap()
            .trim(),
            service_pid.as_u64().to_string()
        );
        // This fixture has no Agent Runtime. The command runner would
        // correctly exit 127, racing the drain assertion. Allocate the
        // long-lived child via the same /proc/clone helper as the service.
        let agent_pid = spawn_process(
            &procfs,
            Some(shell_pid),
            LiveNamespace::new(
                procfs
                    .live_namespace(shell_pid)
                    .await
                    .unwrap()
                    .snapshot()
                    .child(),
            ),
            Credentials::user("alan"),
            "/bin/alan-agent",
        )
        .await
        .unwrap();
        assert_eq!(
            procfs.try_observe_process_lifecycle(agent_pid),
            Some((Status::Running, None))
        );
        assert_eq!(
            procfs.try_observe_process_lifecycle(shell_pid),
            Some((Status::Running, None))
        );
        let fid = Fid::fresh();
        service
            .walk(Fid::ROOT, fid, &[entry_id.clone(), "ctl".into()])
            .await
            .unwrap();
        service.open(fid, OpenMode::Write).await.unwrap();
        service.write(fid, 0, b"drain").await.unwrap();
        assert_eq!(
            service.write(fid, u64::MAX, b"!").await,
            Err(ErrorCode::BadRequest)
        );
        assert_eq!(service.clunk(fid).await, Err(ErrorCode::BadRequest));
        assert_eq!(
            procfs.try_observe_process_lifecycle(shell_pid),
            Some((Status::Running, None))
        );
        shell
            .write(&format!("/{entry_id}/ctl"), b"drain")
            .await
            .unwrap();
        assert_eq!(
            procfs.try_observe_process_lifecycle(shell_pid),
            Some((Status::Exited, Some(0)))
        );
        assert_eq!(
            procfs.try_observe_process_lifecycle(agent_pid),
            Some((Status::Running, None))
        );
    }

    #[tokio::test]
    async fn local_client_and_shell_entry_enforce_client_actor_view_on_agent_root() {
        let procfs = ProcFs::new();
        let agent_root = Arc::new(AgentRootFs::new_with_process_events(
            Arc::new(procfs.clone()),
            Arc::new(procfs.clone()),
        ));
        let mut namespace = Namespace::new();
        namespace.mount(
            "/proc",
            InProcessTransport::new(Arc::new(procfs.for_spawner(
                None,
                Namespace::new(),
                Credentials::system(),
            ))),
            Access::ReadWrite,
        );
        namespace.mount(
            "/agent",
            InProcessTransport::new(agent_root.clone()),
            Access::ReadWrite,
        );
        for executable in [
            "/bin/local-entry-service",
            SHELL_EXECUTABLE,
            "/bin/alan-agent",
        ] {
            namespace.mount(
                executable,
                InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
                Access::ReadOnly,
            );
        }
        let system = LiveNamespace::new(namespace);
        let service_pid = spawn_process(
            &procfs,
            None,
            system.clone(),
            Credentials::system(),
            "/bin/local-entry-service",
        )
        .await
        .unwrap();
        let root_agent_pid = spawn_process(
            &procfs,
            None,
            system.clone(),
            Credentials::system(),
            "/bin/alan-agent",
        )
        .await
        .unwrap();
        agent_root
            .bind_process(
                root_agent_pid.as_u64().to_string(),
                Arc::new(alan_agentfs::AgentFs::new()),
            )
            .await;
        agent_root
            .set_root_process(root_agent_pid.as_u64().to_string())
            .await;

        let service = LocalEntryService::new_with_agent_root(procfs.clone(), system, agent_root);
        service.set_service_pid(service_pid).await.unwrap();

        let client_ns = InProcessTransport::new(service.namespace_for_local_client());
        let (_, _, shell_ns) = service.create_and_handoff().await.unwrap();
        let shell_ns = InProcessTransport::new(shell_ns);

        for (label, transport) in [("local_client", client_ns), ("shell_entry", shell_ns)] {
            let shell = Shell::new(transport.clone());
            // Engine-owned surfaces fail at dial time with NoAccess and stat.writable == false.
            for (idx, path) in [
                "/agent/root/io/output",
                "/agent/root/machine/tape",
                "/agent/root/machine/ui/activity",
                "/agent/root/machine/ui/events",
                "/agent/root/requests/clone",
                "/agent/root/actions/clone",
            ]
            .into_iter()
            .enumerate()
            {
                let fid = Fid::new(200 + idx as u64);
                let names: Vec<String> = path
                    .split('/')
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                transport
                    .call(Request::Walk {
                        fid: Fid::ROOT,
                        newfid: fid,
                        names,
                    })
                    .await
                    .unwrap();
                let Response::Stat { stat } = transport.call(Request::Stat { fid }).await.unwrap()
                else {
                    panic!("expected Stat");
                };
                assert!(
                    !stat.writable,
                    "{label}: {path} must report stat.writable == false"
                );
                for mode in [
                    OpenMode::Write,
                    OpenMode::WriteExclusive,
                    OpenMode::ReadWrite,
                ] {
                    assert_eq!(
                        transport.call(Request::Open { fid, mode }).await,
                        Err(ErrorCode::NoAccess),
                        "{label}: {path} open({mode:?}) must return NoAccess"
                    );
                }
                transport.call(Request::Clunk { fid }).await.unwrap();
            }

            // Reading io/output and writing io/input and machine/ctl remain allowed.
            assert!(shell.cat("/agent/root/io/output").await.is_ok());
            shell
                .write("/agent/root/io/input", b"client-input")
                .await
                .unwrap();
            shell
                .write("/agent/root/machine/ctl", b"interrupt")
                .await
                .unwrap();
        }
    }
}
