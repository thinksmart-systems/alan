//! `aP` [`FileServer`] implementation for the `/srv/remote-access` Remote
//! Bootstrap Tree (`new/clone`, `request`, `status`, `handoff`, `ctl`, `leases/`).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use alan_agentfs::{AgentActorView, AgentRootFs, AgentRootView};
use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat};
use alan_kernel::Pid;
use async_trait::async_trait;
use tokio::sync::{Mutex, watch};

use super::agent_guard::{
    MAX_BUFFERED_INPUT_BYTES, SubmittedWorkSet, TrackedSurface, check_proc_write_allowed,
    check_yield_response_write_allowed, ensure_tracked_input_payload,
    extract_machine_ctl_submission_id, is_write_intent, normalize_walk_path, target_agent_prefix,
    tracked_surface,
};
use super::{PeerRole, RemoteAccessService, RemoteBootstrapRequest, RemotePeerProvenance};

const MAX_WRITE_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Node {
    Root,
    RootCtl,
    NewDir,
    NewClone,
    BootstrapDir(String),
    BootstrapRequest(String),
    BootstrapStatus(String),
    BootstrapHandoff(String),
    BootstrapCtl(String),
    LeasesDir,
    LeaseDir(String),
    LeaseContextRoot,
    LeaseId(String),
    LeaseStatus(String),
    LeasePid(String),
    LeasePeerId(String),
    LeaseDeviceLabel(String),
    LeaseTransportPath(String),
    LeaseExpiresAt(String),
    LeaseCtl(String),
}

struct FidState {
    node: Node,
    mode: Option<OpenMode>,
    opening: bool,
    clone_name: Option<String>,
    handoff_bytes: Option<Vec<u8>>,
    write_buf: Vec<u8>,
    forwarded_path: Vec<String>,
    tracked_surface: Option<TrackedSurface>,
}

enum RootMode {
    Bootstrap {
        peer: Option<RemotePeerProvenance>,
        admission_gen: u64,
    },
    LeaseContext {
        lease_id: String,
    },
    LeaseAgent {
        inner: Arc<AgentRootView>,
        peer_role: PeerRole,
        submitted_work: SubmittedWorkSet,
        commit_gate: Arc<Mutex<()>>,
        revoked: watch::Receiver<bool>,
    },
    LeaseProc {
        inner: Arc<dyn FileServer>,
        entry_pid: Pid,
        revoked: watch::Receiver<bool>,
    },
}

/// Unified `FileServer` owned by [`RemoteAccessService`] serving:
/// - `/srv/remote-access` (peer-scoped bootstrap or local inspection),
/// - `/mnt/remote` (read-only lineage-local provenance),
/// - lease-scoped `/agent` (submission-ID tracking & revocation fail-closed),
/// - lease-scoped `/proc` (lineage write confinement & revocation fail-closed).
pub(crate) struct RemoteBootstrapFileServer {
    service: Arc<RemoteAccessService>,
    mode: RootMode,
    fids: Mutex<HashMap<Fid, FidState>>,
}

impl RemoteBootstrapFileServer {
    pub(crate) fn new(
        service: Arc<RemoteAccessService>,
        peer: Option<RemotePeerProvenance>,
        admission_gen: u64,
    ) -> Self {
        Self {
            service,
            mode: RootMode::Bootstrap {
                peer,
                admission_gen,
            },
            fids: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn for_lease_context(
        service: Arc<RemoteAccessService>,
        lease_id: String,
    ) -> Arc<Self> {
        Arc::new(Self {
            service,
            mode: RootMode::LeaseContext { lease_id },
            fids: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) fn for_lease_agent(
        service: Arc<RemoteAccessService>,
        agent_root: &Arc<AgentRootFs>,
        peer_role: PeerRole,
        submitted_work: SubmittedWorkSet,
        commit_gate: Arc<Mutex<()>>,
        revoked: watch::Receiver<bool>,
    ) -> Arc<Self> {
        Arc::new(Self {
            service,
            mode: RootMode::LeaseAgent {
                inner: agent_root.actor_view(AgentActorView::Client),
                peer_role,
                submitted_work,
                commit_gate,
                revoked,
            },
            fids: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) fn for_lease_proc(
        service: Arc<RemoteAccessService>,
        inner: Arc<dyn FileServer>,
        entry_pid: Pid,
        revoked: watch::Receiver<bool>,
    ) -> Arc<Self> {
        Arc::new(Self {
            service,
            mode: RootMode::LeaseProc {
                inner,
                entry_pid,
                revoked,
            },
            fids: Mutex::new(HashMap::new()),
        })
    }

    fn root_node(&self) -> Node {
        match &self.mode {
            RootMode::LeaseContext { .. } => Node::LeaseContextRoot,
            _ => Node::Root,
        }
    }

    async fn forwarded_path_of(&self, fid: Fid) -> Vec<String> {
        if fid == Fid::ROOT {
            return Vec::new();
        }
        self.fids
            .lock()
            .await
            .get(&fid)
            .map(|state| state.forwarded_path.clone())
            .unwrap_or_default()
    }

    fn ensure_admitted(&self) -> Result<(), ErrorCode> {
        match &self.mode {
            RootMode::Bootstrap {
                peer: Some(peer),
                admission_gen,
            } if self.service.peer_revocation_gen(&peer.peer_id) != *admission_gen => {
                Err(ErrorCode::NoAccess)
            }
            RootMode::LeaseAgent { revoked, .. } | RootMode::LeaseProc { revoked, .. }
                if *revoked.borrow() =>
            {
                Err(ErrorCode::NoAccess)
            }
            _ => Ok(()),
        }
    }

    fn caller_peer_id(&self) -> Option<&str> {
        match &self.mode {
            RootMode::Bootstrap { peer, .. } => peer.as_ref().map(|p| p.peer_id.as_str()),
            _ => None,
        }
    }

    fn admission_gen(&self) -> u64 {
        match &self.mode {
            RootMode::Bootstrap { admission_gen, .. } => *admission_gen,
            _ => 0,
        }
    }

    fn effective_peer(&self) -> RemotePeerProvenance {
        match &self.mode {
            RootMode::Bootstrap {
                peer: Some(peer), ..
            } => peer.clone(),
            _ => RemotePeerProvenance {
                peer_id: "local-inspection".to_string(),
                device_label: "local".to_string(),
                transport_path: "in-process".to_string(),
                role: super::PeerRole::Standard,
            },
        }
    }

    async fn node_of(&self, fid: Fid) -> Result<Node, ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(self.root_node());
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
            Node::LeaseContextRoot => {
                let RootMode::LeaseContext { lease_id } = &self.mode else {
                    return Err(ErrorCode::NotFound);
                };
                match name {
                    "lease_id" => Ok(Node::LeaseId(lease_id.clone())),
                    "peer_id" => Ok(Node::LeasePeerId(lease_id.clone())),
                    "device_label" => Ok(Node::LeaseDeviceLabel(lease_id.clone())),
                    "transport_path" => Ok(Node::LeaseTransportPath(lease_id.clone())),
                    "lease_expires_at" => Ok(Node::LeaseExpiresAt(lease_id.clone())),
                    _ => Err(ErrorCode::NotFound),
                }
            }
            Node::Root => match name {
                "new" => Ok(Node::NewDir),
                "leases" => Ok(Node::LeasesDir),
                "ctl" => Ok(Node::RootCtl),
                _ => Err(ErrorCode::NotFound),
            },
            Node::NewDir if name == "clone" => Ok(Node::NewClone),
            Node::NewDir => {
                let state = self.service.state.lock().await;
                let entry = state.bootstraps.get(name).ok_or(ErrorCode::NotFound)?;
                if let Some(peer_id) = self.caller_peer_id()
                    && entry.peer.peer_id != peer_id
                {
                    return Err(ErrorCode::NotFound);
                }
                Ok(Node::BootstrapDir(name.to_string()))
            }
            Node::BootstrapDir(id) => match name {
                "request" => Ok(Node::BootstrapRequest(id.clone())),
                "status" => Ok(Node::BootstrapStatus(id.clone())),
                "handoff" => Ok(Node::BootstrapHandoff(id.clone())),
                "ctl" => Ok(Node::BootstrapCtl(id.clone())),
                _ => Err(ErrorCode::NotFound),
            },
            Node::LeasesDir => {
                self.service.expire_due_leases().await;
                let state = self.service.state.lock().await;
                let lease = state.leases.get(name).ok_or(ErrorCode::NotFound)?;
                if let Some(peer_id) = self.caller_peer_id()
                    && lease.peer_id != peer_id
                {
                    return Err(ErrorCode::NotFound);
                }
                Ok(Node::LeaseDir(name.to_string()))
            }
            Node::LeaseDir(id) => match name {
                "status" => Ok(Node::LeaseStatus(id.clone())),
                "pid" => Ok(Node::LeasePid(id.clone())),
                "peer_id" => Ok(Node::LeasePeerId(id.clone())),
                "device_label" => Ok(Node::LeaseDeviceLabel(id.clone())),
                "transport_path" => Ok(Node::LeaseTransportPath(id.clone())),
                "expires_at" => Ok(Node::LeaseExpiresAt(id.clone())),
                "ctl" => Ok(Node::LeaseCtl(id.clone())),
                _ => Err(ErrorCode::NotFound),
            },
            _ => Err(ErrorCode::NotDirectory),
        }
    }

    async fn bytes_for(&self, node: &Node, clone_name: Option<&str>) -> Result<Vec<u8>, ErrorCode> {
        if let Node::NewClone = node
            && let Some(name) = clone_name
        {
            return Ok(format!("{name}\n").into_bytes());
        }

        if matches!(
            node,
            Node::LeasesDir
                | Node::LeaseDir(_)
                | Node::LeaseId(_)
                | Node::LeaseStatus(_)
                | Node::LeasePid(_)
                | Node::LeasePeerId(_)
                | Node::LeaseDeviceLabel(_)
                | Node::LeaseTransportPath(_)
                | Node::LeaseExpiresAt(_)
        ) {
            self.service.expire_due_leases().await;
        }

        let state = self.service.state.lock().await;
        let caller_peer = self.caller_peer_id();
        let bytes = match node {
            Node::Root => b"new\nleases\nctl".to_vec(),
            Node::LeaseContextRoot => {
                b"lease_id\npeer_id\ndevice_label\ntransport_path\nlease_expires_at".to_vec()
            }
            Node::RootCtl => b"revoke <peer_id>\n".to_vec(),
            Node::NewDir => std::iter::once("clone".to_string())
                .chain(
                    state
                        .bootstraps
                        .iter()
                        .filter(|(_, entry)| {
                            caller_peer.is_none_or(|peer_id| entry.peer.peer_id == peer_id)
                        })
                        .map(|(id, _)| id.clone()),
                )
                .collect::<Vec<_>>()
                .join("\n")
                .into_bytes(),
            Node::NewClone => b"open to allocate a remote bootstrap instance\n".to_vec(),
            Node::BootstrapDir(_) => b"request\nstatus\nhandoff\nctl".to_vec(),
            Node::BootstrapRequest(_) => Vec::new(),
            Node::BootstrapStatus(id) => {
                let entry = state.bootstraps.get(id).ok_or(ErrorCode::NotFound)?;
                format!("{}\n", entry.phase.status_label()).into_bytes()
            }
            Node::BootstrapHandoff(_) => Vec::new(),
            Node::BootstrapCtl(_) => b"cancel\n".to_vec(),
            Node::LeasesDir => state
                .leases
                .iter()
                .filter(|(_, lease)| caller_peer.is_none_or(|peer_id| lease.peer_id == peer_id))
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>()
                .join("\n")
                .into_bytes(),
            Node::LeaseDir(_) => {
                b"status\npid\npeer_id\ndevice_label\ntransport_path\nexpires_at\nctl".to_vec()
            }
            Node::LeaseId(id) => {
                let lease = state.leases.get(id).ok_or(ErrorCode::NotFound)?;
                format!("{}\n", lease.lease_id).into_bytes()
            }
            Node::LeaseStatus(id) => {
                let lease = state.leases.get(id).ok_or(ErrorCode::NotFound)?;
                format!("{}\n", lease.status.as_str()).into_bytes()
            }
            Node::LeasePid(id) => {
                let lease = state.leases.get(id).ok_or(ErrorCode::NotFound)?;
                format!("{}\n", lease.entry_pid.as_u64()).into_bytes()
            }
            Node::LeasePeerId(id) => {
                let lease = state.leases.get(id).ok_or(ErrorCode::NotFound)?;
                format!("{}\n", lease.peer_id).into_bytes()
            }
            Node::LeaseDeviceLabel(id) => {
                let lease = state.leases.get(id).ok_or(ErrorCode::NotFound)?;
                format!("{}\n", lease.device_label).into_bytes()
            }
            Node::LeaseTransportPath(id) => {
                let lease = state.leases.get(id).ok_or(ErrorCode::NotFound)?;
                format!("{}\n", lease.transport_path).into_bytes()
            }
            Node::LeaseExpiresAt(id) => {
                let lease = state.leases.get(id).ok_or(ErrorCode::NotFound)?;
                format!("{}\n", lease.expires_at_utc.to_rfc3339()).into_bytes()
            }
            Node::LeaseCtl(_) => b"reattach\nrevoke\n".to_vec(),
        };
        Ok(bytes)
    }

    async fn commit_write(&self, node: &Node, data: &[u8]) -> Result<(), ErrorCode> {
        let text = std::str::from_utf8(data)
            .map_err(|_| ErrorCode::BadRequest)?
            .trim();
        match node {
            Node::BootstrapRequest(id) => {
                let request = if text.is_empty() {
                    RemoteBootstrapRequest::default()
                } else {
                    serde_json::from_str::<RemoteBootstrapRequest>(text)
                        .map_err(|_| ErrorCode::BadRequest)?
                };
                self.service
                    .submit_bootstrap_request(id, self.caller_peer_id(), request)
                    .await
            }
            Node::BootstrapCtl(id) => match text {
                "cancel" => {
                    self.service
                        .cancel_bootstrap(id, self.caller_peer_id())
                        .await
                }
                _ => Err(ErrorCode::BadRequest),
            },
            Node::LeaseCtl(lease_id) => match text {
                "reattach" => {
                    let peer = self.effective_peer();
                    let _ = self.service.attach_lease(&peer, lease_id).await?;
                    Ok(())
                }
                "revoke" | "terminate" => {
                    let _ = self
                        .service
                        .revoke_lease(lease_id, self.caller_peer_id())
                        .await?;
                    Ok(())
                }
                _ => Err(ErrorCode::BadRequest),
            },
            Node::RootCtl => {
                // Only local operator inspection (unscoped view) may revoke arbitrary peers via `/ctl`.
                if !matches!(self.mode, RootMode::Bootstrap { peer: None, .. }) {
                    return Err(ErrorCode::NoAccess);
                }
                let Some(peer_id) = text.strip_prefix("revoke ") else {
                    return Err(ErrorCode::BadRequest);
                };
                let peer_id = peer_id.trim();
                if peer_id.is_empty() {
                    return Err(ErrorCode::BadRequest);
                }
                let _ = self.service.revoke_peer_checked(peer_id).await?;
                Ok(())
            }
            _ => Err(ErrorCode::NoAccess),
        }
    }
}

fn is_writable(node: &Node) -> bool {
    matches!(
        node,
        Node::RootCtl | Node::BootstrapRequest(_) | Node::BootstrapCtl(_) | Node::LeaseCtl(_)
    )
}

fn qid_for(node: &Node) -> Qid {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    node.hash(&mut hasher);
    Qid {
        kind: match node {
            Node::Root
            | Node::LeaseContextRoot
            | Node::NewDir
            | Node::BootstrapDir(_)
            | Node::LeasesDir
            | Node::LeaseDir(_) => FileKind::Dir,
            Node::NewClone => FileKind::Clone,
            _ => FileKind::File,
        },
        version: 0,
        path: hasher.finish(),
    }
}

#[async_trait]
impl FileServer for RemoteBootstrapFileServer {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        self.ensure_admitted()?;
        match &self.mode {
            RootMode::LeaseAgent { inner, .. } => {
                let qid = inner.walk(fid, newfid, names).await?;
                let path = normalize_walk_path(self.forwarded_path_of(fid).await, names);
                self.fids.lock().await.insert(
                    newfid,
                    FidState {
                        node: Node::Root,
                        mode: None,
                        opening: false,
                        clone_name: None,
                        handoff_bytes: None,
                        write_buf: Vec::new(),
                        forwarded_path: path,
                        tracked_surface: None,
                    },
                );
                return Ok(qid);
            }
            RootMode::LeaseProc { inner, .. } => {
                let qid = inner.walk(fid, newfid, names).await?;
                let path = normalize_walk_path(self.forwarded_path_of(fid).await, names);
                self.fids.lock().await.insert(
                    newfid,
                    FidState {
                        node: Node::Root,
                        mode: None,
                        opening: false,
                        clone_name: None,
                        handoff_bytes: None,
                        write_buf: Vec::new(),
                        forwarded_path: path,
                        tracked_surface: None,
                    },
                );
                return Ok(qid);
            }
            RootMode::Bootstrap { .. } | RootMode::LeaseContext { .. } => {}
        }
        let mut node = {
            let fids = self.fids.lock().await;
            if newfid == Fid::ROOT || fids.contains_key(&newfid) {
                return Err(ErrorCode::BadRequest);
            }
            if fid == Fid::ROOT {
                self.root_node()
            } else {
                fids.get(&fid)
                    .map(|state| state.node.clone())
                    .ok_or(ErrorCode::NotFound)?
            }
        };
        for name in names {
            node = self.child(&node, name).await?;
        }
        let qid = qid_for(&node);
        let mut fids = self.fids.lock().await;
        if fids.contains_key(&newfid) {
            return Err(ErrorCode::BadRequest);
        }
        fids.insert(
            newfid,
            FidState {
                node,
                mode: None,
                opening: false,
                clone_name: None,
                handoff_bytes: None,
                write_buf: Vec::new(),
                forwarded_path: Vec::new(),
                tracked_surface: None,
            },
        );
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        self.ensure_admitted()?;
        match &self.mode {
            RootMode::LeaseAgent {
                inner, peer_role, ..
            } => {
                if is_write_intent(mode) {
                    let path = self.forwarded_path_of(fid).await;
                    check_yield_response_write_allowed(inner.as_ref(), *peer_role, &path).await?;
                }
                let qid = inner.open(fid, mode).await?;
                if is_write_intent(mode) {
                    let mut fids = self.fids.lock().await;
                    if let Some(state) = fids.get_mut(&fid)
                        && let Some(surface) = tracked_surface(&state.forwarded_path)
                    {
                        state.tracked_surface = Some(surface);
                    }
                }
                return Ok(qid);
            }
            RootMode::LeaseProc {
                inner, entry_pid, ..
            } => {
                if is_write_intent(mode) {
                    let path = self.forwarded_path_of(fid).await;
                    check_proc_write_allowed(inner.as_ref(), *entry_pid, &path).await?;
                }
                return inner.open(fid, mode).await;
            }
            RootMode::Bootstrap { .. } | RootMode::LeaseContext { .. } => {}
        }
        let node = if fid == Fid::ROOT {
            self.root_node()
        } else {
            let mut fids = self.fids.lock().await;
            let state = fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
            if state.mode.is_some() || state.opening {
                return Err(ErrorCode::BadRequest);
            }
            let node = state.node.clone();
            let allowed = match &node {
                Node::BootstrapRequest(_) => mode == OpenMode::Write,
                Node::RootCtl | Node::BootstrapCtl(_) | Node::LeaseCtl(_) => {
                    matches!(mode, OpenMode::Read | OpenMode::Write)
                }
                _ => mode == OpenMode::Read,
            };
            if !allowed {
                return Err(ErrorCode::NoAccess);
            }
            state.opening = true;
            node
        };
        if fid == Fid::ROOT && mode != OpenMode::Read {
            return Err(ErrorCode::NoAccess);
        }

        let clone_result = if node == Node::NewClone {
            self.service
                .allocate_bootstrap(self.effective_peer(), self.admission_gen())
                .await
                .map(Some)
        } else {
            Ok(None)
        };

        if fid != Fid::ROOT {
            match clone_result {
                Ok(clone_name) => {
                    let mut fids = self.fids.lock().await;
                    let Some(state) = fids.get_mut(&fid) else {
                        drop(fids);
                        if let Some(id) = clone_name {
                            let _ = self
                                .service
                                .cancel_bootstrap(&id, self.caller_peer_id())
                                .await;
                        }
                        return Err(ErrorCode::NotFound);
                    };
                    state.opening = false;
                    state.mode = Some(mode);
                    state.clone_name = clone_name;
                }
                Err(err) => {
                    let mut fids = self.fids.lock().await;
                    if let Some(state) = fids.get_mut(&fid) {
                        state.opening = false;
                    }
                    return Err(err);
                }
            }
        } else {
            let _ = clone_result?;
        }
        Ok(qid_for(&node))
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        self.ensure_admitted()?;
        match &self.mode {
            RootMode::LeaseAgent { inner, .. } => return inner.read(fid, offset, count).await,
            RootMode::LeaseProc { inner, .. } => return inner.read(fid, offset, count).await,
            RootMode::Bootstrap { .. } | RootMode::LeaseContext { .. } => {}
        }
        let (node, clone_name, cached_handoff) = if fid == Fid::ROOT {
            (self.root_node(), None, None)
        } else {
            let fids = self.fids.lock().await;
            let state = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            if state.mode != Some(OpenMode::Read) {
                return Err(ErrorCode::NoAccess);
            }
            (
                state.node.clone(),
                state.clone_name.clone(),
                state.handoff_bytes.clone(),
            )
        };

        let bytes = if let Node::BootstrapHandoff(bootstrap_id) = &node {
            if let Some(cached) = cached_handoff {
                cached
            } else {
                let receipt = self
                    .service
                    .consume_handoff(bootstrap_id, self.caller_peer_id())
                    .await?;
                let mut encoded = serde_json::to_vec(&receipt).map_err(|_| ErrorCode::Io)?;
                encoded.push(b'\n');
                let mut fids = self.fids.lock().await;
                if let Some(state) = fids.get_mut(&fid) {
                    state.handoff_bytes = Some(encoded.clone());
                }
                encoded
            }
        } else {
            self.bytes_for(&node, clone_name.as_deref()).await?
        };

        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        let end = start.saturating_add(count as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        self.ensure_admitted()?;
        match &self.mode {
            RootMode::LeaseAgent {
                inner, peer_role, ..
            } => {
                let path = self.forwarded_path_of(fid).await;
                check_yield_response_write_allowed(inner.as_ref(), *peer_role, &path).await?;
                let is_buffered = {
                    let mut fids = self.fids.lock().await;
                    if let Some(state) = fids.get_mut(&fid)
                        && state.tracked_surface.is_some()
                    {
                        let start = usize::try_from(offset).map_err(|_| ErrorCode::BadRequest)?;
                        let end = start.checked_add(data.len()).ok_or(ErrorCode::BadRequest)?;
                        if end > MAX_BUFFERED_INPUT_BYTES {
                            return Err(ErrorCode::BadRequest);
                        }
                        if end > state.write_buf.len() {
                            state.write_buf.resize(end, 0);
                        }
                        state.write_buf[start..end].copy_from_slice(data);
                        true
                    } else {
                        false
                    }
                };
                if is_buffered {
                    return Ok(data.len() as u32);
                }
                return inner.write(fid, offset, data).await;
            }
            RootMode::LeaseProc {
                inner, entry_pid, ..
            } => {
                let path = self.forwarded_path_of(fid).await;
                check_proc_write_allowed(inner.as_ref(), *entry_pid, &path).await?;
                return inner.write(fid, offset, data).await;
            }
            RootMode::Bootstrap { .. } | RootMode::LeaseContext { .. } => {}
        }
        let mut fids = self.fids.lock().await;
        let state = fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
        if !is_writable(&state.node) || state.mode != Some(OpenMode::Write) {
            return Err(ErrorCode::NoAccess);
        }
        let start = usize::try_from(offset).map_err(|_| ErrorCode::BadRequest)?;
        let end = start.checked_add(data.len()).ok_or(ErrorCode::BadRequest)?;
        if end > MAX_WRITE_BYTES {
            return Err(ErrorCode::BadRequest);
        }
        state.write_buf.resize(state.write_buf.len().max(end), 0);
        state.write_buf[start..end].copy_from_slice(data);
        Ok(data.len() as u32)
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        self.ensure_admitted()?;
        match &self.mode {
            RootMode::LeaseAgent { inner, .. } => return inner.stat(fid).await,
            RootMode::LeaseProc { inner, .. } => return inner.stat(fid).await,
            RootMode::Bootstrap { .. } | RootMode::LeaseContext { .. } => {}
        }
        let node = self.node_of(fid).await?;
        let length = self.bytes_for(&node, None).await?.len() as u64;
        Ok(Stat {
            name: String::new(),
            qid: qid_for(&node),
            length,
            executable: false,
            writable: is_writable(&node),
        })
    }

    async fn create(
        &self,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        self.ensure_admitted()?;
        match &self.mode {
            RootMode::LeaseAgent { inner, .. } => {
                let qid = inner.create(fid, newfid, name, kind).await?;
                let mut path = self.forwarded_path_of(fid).await;
                path.push(name.to_string());
                self.fids.lock().await.insert(
                    newfid,
                    FidState {
                        node: Node::Root,
                        mode: None,
                        opening: false,
                        clone_name: None,
                        handoff_bytes: None,
                        write_buf: Vec::new(),
                        forwarded_path: path,
                        tracked_surface: None,
                    },
                );
                Ok(qid)
            }
            RootMode::LeaseProc {
                inner, entry_pid, ..
            } => {
                let mut path = self.forwarded_path_of(fid).await;
                path.push(name.to_string());
                check_proc_write_allowed(inner.as_ref(), *entry_pid, &path).await?;
                let qid = inner.create(fid, newfid, name, kind).await?;
                self.fids.lock().await.insert(
                    newfid,
                    FidState {
                        node: Node::Root,
                        mode: None,
                        opening: false,
                        clone_name: None,
                        handoff_bytes: None,
                        write_buf: Vec::new(),
                        forwarded_path: path,
                        tracked_surface: None,
                    },
                );
                Ok(qid)
            }
            RootMode::Bootstrap { .. } | RootMode::LeaseContext { .. } => {
                Err(ErrorCode::Unsupported)
            }
        }
    }

    async fn remove(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.ensure_admitted()?;
        match &self.mode {
            RootMode::LeaseAgent { inner, .. } => inner.remove(fid).await,
            RootMode::LeaseProc {
                inner, entry_pid, ..
            } => {
                let path = self.forwarded_path_of(fid).await;
                check_proc_write_allowed(inner.as_ref(), *entry_pid, &path).await?;
                inner.remove(fid).await
            }
            RootMode::Bootstrap { .. } | RootMode::LeaseContext { .. } => {
                Err(ErrorCode::Unsupported)
            }
        }
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        match &self.mode {
            RootMode::LeaseAgent {
                inner,
                peer_role,
                submitted_work,
                commit_gate,
                ..
            } => {
                let state = self.fids.lock().await.remove(&fid);
                let mut commit_err = None;
                if let Some(state) = state
                    && let Some(surface) = state.tracked_surface
                    && !state.write_buf.is_empty()
                    && !super::is_aborting_uncommitted_writes()
                {
                    let _commit_guard = commit_gate.lock().await;
                    let commit_res: Result<(), ErrorCode> = async {
                        self.ensure_admitted()?;
                        match surface {
                            TrackedSurface::IoInput => {
                                let (payload, submission_id) =
                                    ensure_tracked_input_payload(&state.write_buf)?;
                                inner.write(fid, 0, &payload).await?;
                                if let (Some(target_prefix), Some(id)) =
                                    (target_agent_prefix(&state.forwarded_path), submission_id)
                                {
                                    submitted_work
                                        .lock()
                                        .unwrap_or_else(|p| p.into_inner())
                                        .insert((target_prefix, id));
                                }
                            }
                            TrackedSurface::MachineCtl => {
                                let id = extract_machine_ctl_submission_id(&state.write_buf)?;
                                inner.write(fid, 0, &state.write_buf).await?;
                                if let (Some(target_prefix), Some(id)) =
                                    (target_agent_prefix(&state.forwarded_path), id)
                                {
                                    submitted_work
                                        .lock()
                                        .unwrap_or_else(|p| p.into_inner())
                                        .insert((target_prefix, id));
                                }
                            }
                            TrackedSurface::RequestResponse => {
                                check_yield_response_write_allowed(
                                    inner.as_ref(),
                                    *peer_role,
                                    &state.forwarded_path,
                                )
                                .await?;
                                inner.write(fid, 0, &state.write_buf).await?;
                            }
                        }
                        Ok(())
                    }
                    .await;
                    if let Err(err) = commit_res {
                        commit_err = Some(err);
                    }
                }
                let clunk_res = inner.clunk(fid).await;
                if let Some(err) = commit_err {
                    return Err(err);
                }
                return clunk_res;
            }
            RootMode::LeaseProc { inner, .. } => {
                self.fids.lock().await.remove(&fid);
                return inner.clunk(fid).await;
            }
            RootMode::Bootstrap { .. } | RootMode::LeaseContext { .. } => {}
        }
        if fid == Fid::ROOT {
            return Ok(());
        }
        let state = self
            .fids
            .lock()
            .await
            .remove(&fid)
            .ok_or(ErrorCode::NotFound)?;
        if state.mode == Some(OpenMode::Write) && !super::is_aborting_uncommitted_writes() {
            self.ensure_admitted()?;
            self.commit_write(&state.node, &state.write_buf).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl FileServer for RemoteAccessService {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        self.local_inspection_server()
            .await?
            .walk(fid, newfid, names)
            .await
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        self.local_inspection_server().await?.open(fid, mode).await
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        self.local_inspection_server()
            .await?
            .read(fid, offset, count)
            .await
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        self.local_inspection_server()
            .await?
            .write(fid, offset, data)
            .await
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        self.local_inspection_server().await?.stat(fid).await
    }

    async fn create(
        &self,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        self.local_inspection_server()
            .await?
            .create(fid, newfid, name, kind)
            .await
    }

    async fn remove(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.local_inspection_server().await?.remove(fid).await
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.local_inspection_server().await?.clunk(fid).await
    }
}
