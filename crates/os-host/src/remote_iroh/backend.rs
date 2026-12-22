//! Integration boundary between the replaceable Iroh byte transport and `/srv/remote-access`.
//!
//! Mirrors the exact M2.1 `RemoteAccessService` interface (`alan_service_manager::remote_access`)
//! so `IrohRemoteServer` plugs into `/srv/remote-access` with a 1:1 adapter and zero glue drift.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat, WireError};
use alan_kernel::Pid;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufRead, AsyncWrite};
use tokio::sync::watch;

/// Peer provenance established by the authenticated byte transport (TLS Ed25519 `NodeId`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePeerProvenance {
    /// Authenticated Ed25519 `NodeId` (`iroh::EndpointId`).
    pub peer_id: String,
    /// Human-readable device label from the local Host Store allowlist.
    pub device_label: String,
    /// Observed transport path (`"direct"` or `"relay"`).
    pub transport_path: String,
}

/// Request written to `/srv/remote-access/new/<id>/request`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteBootstrapRequest {
    /// Requested lease TTL in seconds (clamped by service policy).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_ttl_secs: Option<u64>,
    /// Optional user identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

/// Receipt returned by one-shot blocking read of `/srv/remote-access/new/<id>/handoff`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHandoffReceipt {
    pub bootstrap_id: String,
    pub lease_id: String,
    pub entry_pid: u64,
    pub peer_id: String,
    pub lease_expires_at: String,
}

/// Lifecycle state of a Remote Attachment Lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteLeaseStatus {
    Active,
    Detached,
    Expired,
    Revoked,
}

/// Neutral metadata exposed for each entry under `leases/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteLeaseMetadata {
    pub lease_id: String,
    pub entry_pid: u64,
    pub peer_id: String,
    pub device_label: String,
    pub transport_path: String,
    pub status: RemoteLeaseStatus,
    pub expires_at: String,
}

/// Cheaply cloneable cancellation signal fired on peer revocation or lease expiry.
#[derive(Clone, Debug)]
pub struct RemoteRevocationSignal {
    rx: watch::Receiver<bool>,
}

impl RemoteRevocationSignal {
    /// Create a revocation signal from a `watch::Receiver<bool>`.
    pub fn new(rx: watch::Receiver<bool>) -> Self {
        Self { rx }
    }

    /// Wait until revocation or lease expiry is signalled.
    pub async fn cancelled(&mut self) {
        if *self.rx.borrow() {
            return;
        }
        while self.rx.changed().await.is_ok() {
            if *self.rx.borrow() {
                return;
            }
        }
    }

    /// Return whether revocation has already been signalled.
    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }
}

/// Attached remote namespace handle returned by `attach_lease`.
pub struct RemoteNamespaceAttachment {
    pub lease_id: String,
    pub entry_pid: Pid,
    pub namespace: Arc<dyn FileServer>,
    pub revoked: RemoteRevocationSignal,
}

/// Summary of work performed when revoking a peer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteRevocationReport {
    pub peer_id: String,
    pub revoked_leases: Vec<String>,
    pub terminated_pids: Vec<u64>,
    pub cancelled_bootstraps: Vec<String>,
}

/// Hook registered by the byte transport so peer revocation immediately drops QUIC connections.
#[async_trait]
pub trait RemoteTransportRevocationHook: Send + Sync {
    /// Called immediately when `peer_id` is revoked.
    async fn on_peer_revoked(&self, peer_id: &str);
}

/// Replaceable backend contract between the Iroh byte transport and `/srv/remote-access`.
#[async_trait]
pub trait RemoteAccessBackend: Send + Sync {
    /// Return a peer-scoped `/srv/remote-access` aP `FileServer` for bootstrap and lease discovery.
    fn bootstrap_server_for_peer(&self, peer: RemotePeerProvenance) -> Arc<dyn FileServer>;

    /// Validate `peer_id` ownership and lease validity, returning the direct namespace root.
    fn attach_lease(
        &self,
        peer: &RemotePeerProvenance,
        lease_id: &str,
    ) -> Result<RemoteNamespaceAttachment, ErrorCode>;

    /// Serve an attached namespace over `(reader, writer)`, raced against revocation.
    async fn serve_attached_namespace<R, W>(
        &self,
        mut attachment: RemoteNamespaceAttachment,
        reader: R,
        writer: W,
    ) -> Result<(), WireError>
    where
        Self: Sized,
        R: AsyncBufRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin,
    {
        let lease_id = attachment.lease_id.clone();
        let export = alan_ap::export_file_server(attachment.namespace, reader, writer);
        tokio::pin!(export);
        let result = tokio::select! {
            res = &mut export => res,
            () = attachment.revoked.cancelled() => Err(WireError::Closed),
        };
        if !attachment.revoked.is_cancelled() {
            self.mark_lease_detached(&lease_id);
        }
        result
    }

    /// Mark an active lease as detached when transport drops without revocation.
    fn mark_lease_detached(&self, lease_id: &str);

    /// Revoke all pending bootstraps, active leases, and remote lineages for `peer_id`.
    async fn revoke_peer(&self, peer_id: &str) -> RemoteRevocationReport;

    /// Register the byte-transport revocation callback.
    fn set_revocation_hook(&self, hook: Arc<dyn RemoteTransportRevocationHook>);

    /// List all known remote leases.
    fn list_leases(&self) -> Vec<RemoteLeaseMetadata>;
}

/// Callback invoked when a standalone remote entry lineage is created or terminated.
pub type NamespaceFactory =
    Arc<dyn Fn(&RemotePeerProvenance) -> (Pid, Arc<dyn FileServer>) + Send + Sync>;

/// Callback invoked when a remote lineage is terminated on revocation or lease expiry.
pub type LineageTerminator = Arc<dyn Fn(Pid) + Send + Sync>;

struct StandaloneBootstrap {
    peer: RemotePeerProvenance,
    request: Option<RemoteBootstrapRequest>,
    handoff_consumed: bool,
    lease_id: Option<String>,
}

struct StandaloneLease {
    meta: RemoteLeaseMetadata,
    expires_unix: u64,
    namespace: Arc<dyn FileServer>,
    revoked_tx: watch::Sender<bool>,
}

struct StandaloneState {
    next_id: u64,
    bootstraps: BTreeMap<String, StandaloneBootstrap>,
    leases: BTreeMap<String, StandaloneLease>,
    hook: Option<Arc<dyn RemoteTransportRevocationHook>>,
}

/// Self-contained `/srv/remote-access` backend used by `AlanOsHost` and Iroh transport tests.
///
/// Exports the exact `new/clone` -> `new/<id>/{request,status,handoff,ctl}` and
/// `leases/<lease_id>/{status,pid,peer_id,device_label,transport_path,expires_at,ctl}` aP tree.
pub struct StandaloneRemoteAccessBackend {
    namespace_factory: NamespaceFactory,
    lineage_terminator: LineageTerminator,
    default_lease_ttl: Duration,
    state: Arc<Mutex<StandaloneState>>,
}

impl StandaloneRemoteAccessBackend {
    /// Construct a standalone `/srv/remote-access` backend with custom namespace and kill hooks.
    pub fn new(
        namespace_factory: NamespaceFactory,
        lineage_terminator: LineageTerminator,
        default_lease_ttl: Duration,
    ) -> Self {
        Self {
            namespace_factory,
            lineage_terminator,
            default_lease_ttl,
            state: Arc::new(Mutex::new(StandaloneState {
                next_id: 1,
                bootstraps: BTreeMap::new(),
                leases: BTreeMap::new(),
                hook: None,
            })),
        }
    }

    fn allocate_bootstrap(&self, peer: &RemotePeerProvenance) -> String {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let id = format!("b{}", guard.next_id);
        guard.next_id += 1;
        guard.bootstraps.insert(
            id.clone(),
            StandaloneBootstrap {
                peer: peer.clone(),
                request: None,
                handoff_consumed: false,
                lease_id: None,
            },
        );
        id
    }

    fn perform_handoff(
        &self,
        peer: &RemotePeerProvenance,
        id: &str,
    ) -> Result<RemoteHandoffReceipt, ErrorCode> {
        let (request, lease_id) = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let lid = format!("lease-{}", guard.next_id);
            guard.next_id += 1;
            let entry = guard.bootstraps.get_mut(id).ok_or(ErrorCode::NotFound)?;
            if entry.peer.peer_id != peer.peer_id || entry.handoff_consumed {
                return Err(ErrorCode::BadRequest);
            }
            entry.handoff_consumed = true;
            let req = entry.request.clone().unwrap_or_default();
            entry.lease_id = Some(lid.clone());
            (req, lid)
        };

        let (entry_pid, namespace) = (self.namespace_factory)(peer);
        let ttl_secs = request
            .lease_ttl_secs
            .unwrap_or(self.default_lease_ttl.as_secs())
            .clamp(5, 86_400);
        let now_unix = unix_now_secs();
        let expires_unix = now_unix.saturating_add(ttl_secs);
        let expires_at = format_rfc3339_unix(expires_unix);
        let (revoked_tx, _revoked_rx) = watch::channel(false);

        let meta = RemoteLeaseMetadata {
            lease_id: lease_id.clone(),
            entry_pid: entry_pid.as_u64(),
            peer_id: peer.peer_id.clone(),
            device_label: peer.device_label.clone(),
            transport_path: peer.transport_path.clone(),
            status: RemoteLeaseStatus::Active,
            expires_at: expires_at.clone(),
        };

        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.leases.insert(
            lease_id.clone(),
            StandaloneLease {
                meta,
                expires_unix,
                namespace,
                revoked_tx,
            },
        );
        guard.bootstraps.remove(id);

        Ok(RemoteHandoffReceipt {
            bootstrap_id: id.to_string(),
            lease_id,
            entry_pid: entry_pid.as_u64(),
            peer_id: peer.peer_id.clone(),
            lease_expires_at: expires_at,
        })
    }
}

#[async_trait]
impl RemoteAccessBackend for StandaloneRemoteAccessBackend {
    fn bootstrap_server_for_peer(&self, peer: RemotePeerProvenance) -> Arc<dyn FileServer> {
        Arc::new(BootstrapTreeServer {
            backend: Arc::new(StandaloneHandle {
                state: Arc::clone(&self.state),
                namespace_factory: Arc::clone(&self.namespace_factory),
                default_lease_ttl: self.default_lease_ttl,
            }),
            peer,
            fids: Mutex::new(HashMap::from([(Fid::ROOT, NodePath::Root)])),
        })
    }

    fn attach_lease(
        &self,
        peer: &RemotePeerProvenance,
        lease_id: &str,
    ) -> Result<RemoteNamespaceAttachment, ErrorCode> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let lease = guard.leases.get_mut(lease_id).ok_or(ErrorCode::NotFound)?;
        if lease.meta.peer_id != peer.peer_id {
            return Err(ErrorCode::NoAccess);
        }
        if matches!(
            lease.meta.status,
            RemoteLeaseStatus::Revoked | RemoteLeaseStatus::Expired
        ) || unix_now_secs() > lease.expires_unix
        {
            lease.meta.status = RemoteLeaseStatus::Expired;
            let _ = lease.revoked_tx.send(true);
            return Err(ErrorCode::NoAccess);
        }
        lease.meta.status = RemoteLeaseStatus::Active;
        lease.meta.transport_path = peer.transport_path.clone();
        Ok(RemoteNamespaceAttachment {
            lease_id: lease.meta.lease_id.clone(),
            entry_pid: Pid::new(lease.meta.entry_pid),
            namespace: Arc::clone(&lease.namespace),
            revoked: RemoteRevocationSignal::new(lease.revoked_tx.subscribe()),
        })
    }

    fn mark_lease_detached(&self, lease_id: &str) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(lease) = guard.leases.get_mut(lease_id)
            && lease.meta.status == RemoteLeaseStatus::Active
        {
            lease.meta.status = RemoteLeaseStatus::Detached;
        }
    }

    async fn revoke_peer(&self, peer_id: &str) -> RemoteRevocationReport {
        let (report, hook, pids_to_kill) = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let cancelled_bootstraps: Vec<String> = guard
                .bootstraps
                .iter()
                .filter(|(_, b)| b.peer.peer_id == peer_id)
                .map(|(id, _)| id.clone())
                .collect();
            for id in &cancelled_bootstraps {
                guard.bootstraps.remove(id);
            }
            let mut revoked_leases = Vec::new();
            let mut terminated_pids = Vec::new();
            for (lease_id, lease) in guard.leases.iter_mut() {
                if lease.meta.peer_id == peer_id
                    && !matches!(lease.meta.status, RemoteLeaseStatus::Revoked)
                {
                    lease.meta.status = RemoteLeaseStatus::Revoked;
                    let _ = lease.revoked_tx.send(true);
                    revoked_leases.push(lease_id.clone());
                    terminated_pids.push(lease.meta.entry_pid);
                }
            }
            let pids_to_kill: Vec<Pid> = terminated_pids.iter().copied().map(Pid::new).collect();
            (
                RemoteRevocationReport {
                    peer_id: peer_id.to_string(),
                    revoked_leases,
                    terminated_pids,
                    cancelled_bootstraps,
                },
                guard.hook.clone(),
                pids_to_kill,
            )
        };

        for pid in pids_to_kill {
            (self.lineage_terminator)(pid);
        }
        if let Some(hook) = hook {
            hook.on_peer_revoked(peer_id).await;
        }
        report
    }

    fn set_revocation_hook(&self, hook: Arc<dyn RemoteTransportRevocationHook>) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.hook = Some(hook);
    }

    fn list_leases(&self) -> Vec<RemoteLeaseMetadata> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.leases.values().map(|l| l.meta.clone()).collect()
    }
}

struct StandaloneHandle {
    state: Arc<Mutex<StandaloneState>>,
    namespace_factory: NamespaceFactory,
    default_lease_ttl: Duration,
}

impl StandaloneHandle {
    fn as_backend(&self) -> StandaloneRemoteAccessBackend {
        StandaloneRemoteAccessBackend {
            namespace_factory: Arc::clone(&self.namespace_factory),
            lineage_terminator: Arc::new(|_| {}),
            default_lease_ttl: self.default_lease_ttl,
            state: Arc::clone(&self.state),
        }
    }
}

#[derive(Clone, Debug)]
enum NodePath {
    Root,
    NewDir,
    NewClone(Option<String>),
    BootstrapDir(String),
    BootstrapFile(String, String, Option<Vec<u8>>),
    LeasesDir,
    LeaseDir(String),
    LeaseFile(String, String),
}

struct BootstrapTreeServer {
    backend: Arc<StandaloneHandle>,
    peer: RemotePeerProvenance,
    fids: Mutex<HashMap<Fid, NodePath>>,
}

#[async_trait]
impl FileServer for BootstrapTreeServer {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let mut current = self
            .fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&fid)
            .cloned()
            .ok_or(ErrorCode::NotFound)?;

        for name in names {
            current = match (&current, name.as_str()) {
                (NodePath::Root, "new") => NodePath::NewDir,
                (NodePath::Root, "leases") => NodePath::LeasesDir,
                (NodePath::NewDir, "clone") => NodePath::NewClone(None),
                (NodePath::NewDir, id) => {
                    let guard = self.backend.state.lock().unwrap_or_else(|p| p.into_inner());
                    let entry = guard.bootstraps.get(id).ok_or(ErrorCode::NotFound)?;
                    if entry.peer.peer_id != self.peer.peer_id {
                        return Err(ErrorCode::NoAccess);
                    }
                    NodePath::BootstrapDir(id.to_string())
                }
                (NodePath::BootstrapDir(id), file @ ("request" | "status" | "handoff" | "ctl")) => {
                    NodePath::BootstrapFile(id.clone(), file.to_string(), None)
                }
                (NodePath::LeasesDir, lease_id) => {
                    let guard = self.backend.state.lock().unwrap_or_else(|p| p.into_inner());
                    let lease = guard.leases.get(lease_id).ok_or(ErrorCode::NotFound)?;
                    if lease.meta.peer_id != self.peer.peer_id {
                        return Err(ErrorCode::NoAccess);
                    }
                    NodePath::LeaseDir(lease_id.to_string())
                }
                (
                    NodePath::LeaseDir(id),
                    file @ ("status" | "pid" | "peer_id" | "device_label" | "transport_path"
                    | "expires_at" | "ctl"),
                ) => NodePath::LeaseFile(id.clone(), file.to_string()),
                _ => return Err(ErrorCode::NotFound),
            };
        }

        let qid = node_qid(&current);
        self.fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(newfid, current);
        Ok(qid)
    }

    async fn open(&self, fid: Fid, _mode: OpenMode) -> Result<Qid, ErrorCode> {
        let node = self
            .fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&fid)
            .cloned()
            .ok_or(ErrorCode::NotFound)?;
        if let NodePath::NewClone(None) = node {
            let id = self.backend.as_backend().allocate_bootstrap(&self.peer);
            let updated = NodePath::NewClone(Some(id));
            let qid = node_qid(&updated);
            self.fids
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(fid, updated);
            return Ok(qid);
        }
        Ok(node_qid(&node))
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let node = self
            .fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&fid)
            .cloned()
            .ok_or(ErrorCode::NotFound)?;
        let bytes = match node {
            NodePath::Root => b"new\nleases\n".to_vec(),
            NodePath::NewDir => b"clone\n".to_vec(),
            NodePath::NewClone(Some(id)) => format!("{id}\n").into_bytes(),
            NodePath::NewClone(None) => return Err(ErrorCode::BadRequest),
            NodePath::BootstrapDir(_) => b"request\nstatus\nhandoff\nctl\n".to_vec(),
            NodePath::BootstrapFile(id, file, cached) => match file.as_str() {
                "status" => b"ready\n".to_vec(),
                "handoff" => {
                    if let Some(bytes) = cached {
                        bytes
                    } else {
                        let receipt = self.backend.as_backend().perform_handoff(&self.peer, &id)?;
                        let encoded = serde_json::to_vec(&receipt).map_err(|_| ErrorCode::Io)?;
                        self.fids.lock().unwrap_or_else(|p| p.into_inner()).insert(
                            fid,
                            NodePath::BootstrapFile(id, file, Some(encoded.clone())),
                        );
                        encoded
                    }
                }
                _ => Vec::new(),
            },
            NodePath::LeasesDir => {
                let guard = self.backend.state.lock().unwrap_or_else(|p| p.into_inner());
                let mut listing = String::new();
                for lease in guard.leases.values() {
                    if lease.meta.peer_id == self.peer.peer_id
                        && matches!(
                            lease.meta.status,
                            RemoteLeaseStatus::Active | RemoteLeaseStatus::Detached
                        )
                    {
                        listing.push_str(&lease.meta.lease_id);
                        listing.push('\n');
                    }
                }
                listing.into_bytes()
            }
            NodePath::LeaseDir(_) => {
                b"status\npid\npeer_id\ndevice_label\ntransport_path\nexpires_at\nctl\n".to_vec()
            }
            NodePath::LeaseFile(id, file) => {
                let guard = self.backend.state.lock().unwrap_or_else(|p| p.into_inner());
                let lease = guard.leases.get(&id).ok_or(ErrorCode::NotFound)?;
                let text = match file.as_str() {
                    "status" => format!("{:?}\n", lease.meta.status).to_lowercase(),
                    "pid" => format!("{}\n", lease.meta.entry_pid),
                    "peer_id" => format!("{}\n", lease.meta.peer_id),
                    "device_label" => format!("{}\n", lease.meta.device_label),
                    "transport_path" => format!("{}\n", lease.meta.transport_path),
                    "expires_at" => format!("{}\n", lease.meta.expires_at),
                    _ => String::new(),
                };
                text.into_bytes()
            }
        };
        Ok(slice_bytes(&bytes, offset, count))
    }

    async fn write(&self, fid: Fid, _offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        let node = self
            .fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&fid)
            .cloned()
            .ok_or(ErrorCode::NotFound)?;
        match node {
            NodePath::BootstrapFile(id, file, _) if file == "request" => {
                let parsed: RemoteBootstrapRequest = if data.is_empty() {
                    RemoteBootstrapRequest::default()
                } else {
                    serde_json::from_slice(data).map_err(|_| ErrorCode::BadRequest)?
                };
                let mut guard = self.backend.state.lock().unwrap_or_else(|p| p.into_inner());
                let entry = guard.bootstraps.get_mut(&id).ok_or(ErrorCode::NotFound)?;
                entry.request = Some(parsed);
                Ok(data.len() as u32)
            }
            NodePath::BootstrapFile(id, file, _) if file == "ctl" => {
                if std::str::from_utf8(data).unwrap_or("").trim() == "cancel" {
                    let mut guard = self.backend.state.lock().unwrap_or_else(|p| p.into_inner());
                    guard.bootstraps.remove(&id);
                }
                Ok(data.len() as u32)
            }
            _ => Err(ErrorCode::NoAccess),
        }
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let node = self
            .fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&fid)
            .cloned()
            .ok_or(ErrorCode::NotFound)?;
        let qid = node_qid(&node);
        Ok(Stat {
            name: String::new(),
            qid,
            length: 0,
            executable: false,
            writable: true,
        })
    }

    async fn create(
        &self,
        _fid: Fid,
        _newfid: Fid,
        _name: &str,
        _kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&fid);
        Ok(())
    }
}

fn node_qid(node: &NodePath) -> Qid {
    let is_dir = matches!(
        node,
        NodePath::Root
            | NodePath::NewDir
            | NodePath::BootstrapDir(_)
            | NodePath::LeasesDir
            | NodePath::LeaseDir(_)
    );
    let kind = if is_dir {
        FileKind::Dir
    } else if matches!(node, NodePath::NewClone(_)) {
        FileKind::Clone
    } else {
        FileKind::File
    };
    Qid {
        kind,
        version: 0,
        path: 1,
    }
}

fn slice_bytes(bytes: &[u8], offset: Offset, count: u32) -> Vec<u8> {
    let start = offset as usize;
    if start >= bytes.len() {
        return Vec::new();
    }
    let end = bytes.len().min(start.saturating_add(count as usize));
    bytes[start..end].to_vec()
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn format_rfc3339_unix(secs: u64) -> String {
    format!("{secs}Z")
}
