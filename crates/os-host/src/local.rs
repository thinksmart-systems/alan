#![allow(
    unsafe_code,
    reason = "POSIX getpeereid, getsockopt SO_PEERCRED, and kill syscalls for local host IPC"
)]
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use alan_ap::{ImportedFileServer, InProcessTransport, export_file_server};
use alan_kernel::MountFs;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinSet;
use uuid::Uuid;

use alan_service_manager::HostMountGrantRecord;
use alan_service_manager::{BOOT_ID_PATH, BOOT_STATE_PATH, HostMountAccess, ServiceManager};

use crate::HostBootConfig;

mod automation;
mod companion_term;
mod connections;
pub(crate) mod endpoint;
mod peer_mounts;
mod project_mount;
mod remote;
mod sessions;

pub use endpoint::{
    HostAlreadyRunning, HostEndpointPaths, HostOwnerKind, HostReadiness, HostStatus,
    UnsupportedProcesslessAttachment,
};
pub use peer_mounts::{MountPeerRequest, PEER_MOUNT_PREFIX, PeerMountRecord};
pub use project_mount::{HostProjectMount, ProjectMountRejected};
pub use remote::{RemoteReachabilityInfo, RemoteReachabilityStatus};
pub use sessions::{OpenSessionRequest, OpenedSession, ResumeSessionRequest, SessionMountSpec};

use connections::{
    read_local_request, read_local_response, write_local_request, write_local_response,
};
use endpoint::{
    LOCAL_ATTACHMENT_PROTOCOL_VERSION, STATUS_VERSION, SingletonLock, current_uid,
    remove_owned_file, remove_stale_owned_file, verify_owned_private_file, write_status,
};

const ATTACHMENT_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_LOCAL_REQUEST_BYTES: usize = 64 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum LocalRequest {
    Attach, // Original Shell Process behavior for older clients.
    AttachClient,
    AttachAutomation {
        process: String,
    },
    ApproveHostMount {
        request_id: String,
        host_path: PathBuf,
    },
    ApproveSecretReadOverride {
        request_id: String,
    },
    MountProject(project_mount::ProjectMountRequest),
    OpenSession(sessions::OpenSessionRequest),
    OpenProjectSession {
        directory: PathBuf,
        request: sessions::OpenSessionRequest,
    },
    StartProject(sessions::StartProject),
    LookupProjectStart {
        boot_id: Uuid,
        submission_id: Uuid,
    },
    ResumeSession(sessions::ResumeSessionRequest),
    LookupResume(sessions::ResumeSessionRequest),
    ReadProjectReply {
        #[serde(default)]
        question: bool,
        boot_id: Uuid,
        decision: alan_agent_protocol::continuity::DecisionRef,
    },
    CloseSession {
        pid: u64,
    },
    PromoteWorkspace {
        workspace: String,
        reviewed_patch: String,
    },
    CancelHostMount {
        request_id: String,
    },
    RevokeHostMount {
        grant_id: String,
    },
    ReloadConnections,
    RootTrustPosture,
    IssueRemotePairToken {
        ttl_secs: u64,
        host_label: Option<String>,
        #[serde(default)]
        role: crate::remote_iroh::PeerRole,
    },
    RevokeRemotePeer {
        selector: String,
    },
    RemoteStatus,
    SetRemoteReachability {
        enabled: bool,
        #[serde(default)]
        relays: Vec<String>,
    },
    MountPeer(peer_mounts::MountPeerRequest),
    UnmountPeer {
        alias: String,
        target_pid: Option<u64>,
    },
    ListPeerMounts,
    MountCompanionTerm(alan_service_manager::CompanionMountRequest),
    RefreshCompanionTerm {
        session_id: String,
    },
    RevokeCompanionTerm {
        reason: String,
    },
    CompanionTermStatus,
    ConfirmBrowserHighImpactYield {
        yield_id: String,
        approve: bool,
    },
    ReleaseBrowserTakeover {
        tab_id: String,
    },
}

#[derive(Default, Serialize, Deserialize)]
struct LocalResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation_id: Option<Uuid>,
    boot_id: Uuid,
    grant: Option<HostMountGrantRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<sessions::OpenedSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_reply: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_question: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root_trust_posture: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pair_token: Option<crate::remote_iroh::PairingToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revocation: Option<alan_service_manager::RevocationReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_status: Option<remote::RemoteReachabilityStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    peer_mount: Option<peer_mounts::PeerMountRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    peer_mounts: Option<Vec<peer_mounts::PeerMountRecord>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    companion_term: Option<alan_service_manager::CompanionMountStatus>,
    error: Option<String>,
}

impl LocalResponse {
    fn empty(boot_id: Uuid) -> Self {
        Self {
            boot_id,
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostProcessReference {
    pub boot_id: Uuid,
    pub pid: u64,
}

impl HostProcessReference {
    pub fn validate(self, attachment: &AttachedNamespace) -> Result<u64> {
        ensure!(
            self.boot_id == attachment.boot_id,
            "Process Reference belongs to an earlier Alan OS boot"
        );
        Ok(self.pid)
    }
}

pub struct AlanOsHost {
    paths: HostEndpointPaths,
    status: HostStatus,
    listener: UnixListener,
    singleton: SingletonLock,
    service_manager: ServiceManager,
    session_defaults: crate::boot::SessionDefaults,
    cow_runtime: Option<crate::CowHostRuntime>,
    reified_mounts: Option<crate::ReifiedMountManager>,
    remote_server: Option<Arc<crate::remote_iroh::IrohRemoteServer>>,
    remote_store_override: Option<crate::remote_iroh::RemoteHostStore>,
    remote_relay_override: Option<crate::remote_iroh::IrohRelayConfig>,
}

impl AlanOsHost {
    pub async fn boot(config: HostBootConfig, paths: HostEndpointPaths) -> Result<Self> {
        paths.prepare_private_root()?;
        let singleton = SingletonLock::acquire(&paths.lock)?;
        remove_stale_owned_file(&paths.socket)?;
        remove_stale_owned_file(&paths.status)?;

        let owner_kind = config.owner_kind();
        let session_defaults = config.session_defaults();
        let (service_manager, cow_runtime, reified_mounts) =
            config.boot_service_manager_with_cow().await?;
        let listener = UnixListener::bind(&paths.socket)
            .with_context(|| format!("bind Alan OS attachment {}", paths.socket.display()))?;
        std::fs::set_permissions(&paths.socket, std::fs::Permissions::from_mode(0o600))?;
        verify_owned_private_file(&paths.socket, true)?;

        let status = HostStatus {
            version: STATUS_VERSION,
            local_attachment_protocol_version: LOCAL_ATTACHMENT_PROTOCOL_VERSION,
            boot_id: service_manager.boot_id(),
            pid: std::process::id(),
            owner_kind,
            root_trust_posture: Some(session_defaults.process.trust_posture.as_str().to_string()),
            readiness: HostReadiness::Ready,
            socket: paths.socket.clone(),
        };
        write_status(&paths.status, &status)?;

        Ok(Self {
            paths,
            status,
            listener,
            singleton,
            service_manager,
            session_defaults,
            cow_runtime,
            reified_mounts,
            remote_server: None,
            remote_store_override: None,
            remote_relay_override: None,
        })
    }

    pub fn status(&self) -> &HostStatus {
        &self.status
    }

    /// The effective model for this invocation's callable Root Agent boot binding, if available.
    pub fn root_model(&self) -> Option<&str> {
        self.service_manager.root_model()
    }

    /// Active CoW workspace & `/mnt/branch` runtime for this Host instance, if enabled.
    pub fn cow_runtime(&self) -> Option<&crate::CowHostRuntime> {
        self.cow_runtime.as_ref()
    }

    /// Active reified NFSv3 mount manager for this Host instance, if enabled.
    pub fn reified_mounts(&self) -> Option<&crate::ReifiedMountManager> {
        self.reified_mounts.as_ref()
    }

    /// Live [`alan_service_manager::HostMountService`] owned by this Host instance.
    pub fn host_mount_service(&self) -> Arc<alan_service_manager::HostMountService> {
        self.service_manager.host_mount()
    }

    /// Start (or return) the Service-Manager-owned [`alan_service_manager::RemoteAccessService`]
    /// posted at `/srv/remote-access`.
    pub async fn enable_remote_access(
        &self,
    ) -> Result<Arc<alan_service_manager::RemoteAccessService>> {
        self.service_manager.enable_remote_access().await
    }

    /// Active [`alan_service_manager::RemoteAccessService`] posted at `/srv/remote-access`, if enabled.
    pub fn remote_access_service(&self) -> Option<Arc<alan_service_manager::RemoteAccessService>> {
        self.service_manager.remote_access()
    }

    /// Current Root Agent Process ID.
    pub fn root_pid(&self) -> alan_kernel::Pid {
        self.service_manager.root_pid()
    }

    /// Look up the live [`alan_kernel::LiveNamespace`] bound to a running Process PID.
    pub async fn live_namespace_for_pid(
        &self,
        pid: alan_kernel::Pid,
    ) -> Option<alan_kernel::LiveNamespace> {
        self.service_manager.live_namespace_for_pid(pid).await
    }

    /// Active Owner Companion `/mnt/term` controller owned by this Host's Service Manager.
    pub fn companion_term(&self) -> Arc<alan_service_manager::OwnerCompanionManager> {
        self.service_manager.companion_term()
    }

    /// Confined `fileserver` package supervisor owned by this Host's Service Manager.
    pub fn fileserver_manager(&self) -> Arc<alan_service_manager::FileserverManager> {
        self.service_manager.fileserver_manager()
    }

    pub async fn serve_until<F>(mut self, shutdown: F) -> Result<()>
    where
        F: std::future::Future<Output = ()>,
    {
        tokio::pin!(shutdown);
        let mut connections = JoinSet::new();
        let service_manager = Arc::new(self.service_manager);
        let session_defaults = Arc::new(self.session_defaults);
        let operations = Arc::<tokio::sync::Mutex<sessions::SessionOperations>>::default();
        let project_operations = Arc::new(std::sync::Mutex::new(
            project_mount::ProjectOperations::default(),
        ));
        let remote_store_override = self.remote_store_override.clone();
        let remote_relay_override = self.remote_relay_override.clone();
        let peer_mounts = Arc::new(peer_mounts::PeerMountManager::new(
            remote_store_override.clone(),
            remote_relay_override.clone(),
        ));
        if let Some(remote_server) = &self.remote_server {
            remote_server.add_revocation_listener(Arc::clone(&peer_mounts)
                as Arc<dyn alan_service_manager::RemoteTransportRevocationHook>);
            remote_server.add_revocation_listener(service_manager.companion_term()
                as Arc<dyn alan_service_manager::RemoteTransportRevocationHook>);
        }
        let remote_server = Arc::new(tokio::sync::Mutex::new(self.remote_server.take()));
        loop {
            tokio::select! {
                _ = &mut shutdown => break,
                accepted = self.listener.accept() => {
                    let (stream, _) = accepted.context("accept Alan OS attachment")?;
                    if peer_uid(&stream)? != current_uid() {
                        tracing::warn!("rejected Alan OS attachment from foreign uid");
                        continue;
                    }
                    let service_manager = service_manager.clone();
                    let session_defaults = session_defaults.clone();
                    let local_entry = service_manager.local_entry();
                    let host_mount = service_manager.host_mount();
                    let connection = service_manager.connection();
                    let root_pid = service_manager.root_pid();
                    let boot_id = self.status.boot_id;
                    let operations = operations.clone();
                    let project_operations = project_operations.clone();
                    let cow_runtime = self.cow_runtime.clone();
                    let remote_server = Arc::clone(&remote_server);
                    let remote_store_override = remote_store_override.clone();
                    let remote_relay_override = remote_relay_override.clone();
                    let peer_mounts = Arc::clone(&peer_mounts);
                    connections.spawn(async move {
                        let (mut read, mut write) = stream.into_split();
                        let completion = |result: Result<()>| LocalResponse {
                            error: result.err().map(|error| error.to_string()),
                            ..LocalResponse::empty(boot_id)
                        };
                        match read_local_request(&mut read).await? {
                            LocalRequest::Attach => {
                                let (entry_id, _, namespace) = local_entry
                                    .create_and_handoff()
                                    .await
                                    .map_err(|error| anyhow::anyhow!(
                                        "create local Shell entry: {error:?}"
                                    ))?;
                                serve_namespace_attachment(
                                    namespace,
                                    Some((local_entry, entry_id)),
                                    None,
                                    read,
                                    write,
                                )
                                .await
                            }
                            LocalRequest::AttachAutomation { process } => {
                                let (namespace, connection) = local_entry
                                    .namespace_for_automation(&process, false)
                                    .await?;
                                serve_namespace_attachment(
                                    namespace,
                                    None,
                                    Some(connection),
                                    read,
                                    write,
                                )
                                .await
                            }
                            LocalRequest::AttachClient => {
                                let namespace = local_entry.namespace_for_local_client();
                                serve_namespace_attachment(namespace, None, None, read, write).await
                            }
                            LocalRequest::ApproveHostMount { request_id, host_path } => {
                                let result = crate::host_mounts::approve_host_mount(
                                    &host_mount,
                                    &request_id,
                                    &host_path,
                                    "native-command-plane",
                                    "local-user",
                                );
                                write_local_response(
                                    &mut write,
                                    LocalResponse {
                                        grant: result.as_ref().ok().cloned(),
                                        error: result.err().map(|error| error.to_string()),
                                        ..LocalResponse::empty(boot_id)
                                    },
                                )
                                .await
                            }
                            LocalRequest::ApproveSecretReadOverride { request_id } => {
                                let result = crate::host_mounts::approve_secret_read_override(
                                    &host_mount,
                                    &request_id,
                                    "local-user",
                                );
                                write_local_response(
                                    &mut write,
                                    LocalResponse {
                                        grant: result.as_ref().ok().cloned(),
                                        error: result.err().map(|error| error.to_string()),
                                        ..LocalResponse::empty(boot_id)
                                    },
                                )
                                .await
                            }
                            LocalRequest::MountProject(request) => {
                                let response = project_operations
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .mount(&host_mount, root_pid, boot_id, request);
                                if let (Some(runtime), Some(grant)) =
                                    (cow_runtime.as_ref(), response.grant.as_ref())
                                {
                                    runtime
                                        .branch_adapter()
                                        .set_default_source_grant(Some(grant.id.clone()));
                                }
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::LookupResume(request) => {
                                let response = operations.lock().await.lookup(boot_id, request);
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::ResumeSession(request) => {
                                let response = operations.lock().await.handle(&service_manager, &session_defaults, boot_id, request).await;
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::LookupProjectStart { boot_id: expected, submission_id } => {
                                let response = operations.lock().await.lookup_start(submission_id, expected, boot_id, &session_defaults, &host_mount);
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::StartProject(request) => {
                                let response = operations.lock().await.start(&service_manager, &session_defaults, boot_id, request).await;
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::OpenProjectSession { directory, request } => {
                                let response = sessions::handle_open_session(&service_manager, &session_defaults, boot_id, request, Some(directory)).await;
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::ReadProjectReply { boot_id: expected, decision, question } => {
                                let response = sessions::history_response(session_defaults, boot_id, expected, decision, question).await?;
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::OpenSession(request) => {
                                let response = sessions::handle_open_session(&service_manager, &session_defaults, boot_id, request, None).await;
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::CloseSession { pid } => {
                                let result = sessions::handle_close_session(&service_manager, pid).await;
                                write_local_response(&mut write, completion(result)).await
                            }
                            LocalRequest::PromoteWorkspace { workspace, reviewed_patch } => {
                                let result = match cow_runtime {
                                    Some(runtime) => runtime
                                        .isolation_adapter()
                                        .promote_workspace(&workspace, &reviewed_patch)
                                        .await
                                        .map_err(anyhow::Error::from),
                                    None => Err(anyhow::anyhow!("CoW workspace unavailable")),
                                };
                                write_local_response(&mut write, completion(result)).await
                            }
                            LocalRequest::CancelHostMount { request_id } => {
                                let result = host_mount.cancel_request(
                                    &request_id,
                                    "cancelled by native user",
                                    "local-user",
                                );
                                write_local_response(&mut write, completion(result)).await
                            }
                            LocalRequest::RevokeHostMount { grant_id } => {
                                write_local_response(
                                    &mut write,
                                    completion(host_mount.revoke(&grant_id, "local-user")),
                                )
                                .await
                            }
                            LocalRequest::ReloadConnections => {
                                write_local_response(
                                    &mut write,
                                    completion(connection.reload_connections().await),
                                )
                                .await
                            }
                            LocalRequest::RootTrustPosture => {
                                let posture = service_manager
                                    .root_trust_posture()
                                    .unwrap_or(session_defaults.process.trust_posture);
                                write_local_response(
                                    &mut write,
                                    LocalResponse {
                                        root_trust_posture: Some(posture.as_str().to_string()),
                                        ..LocalResponse::empty(boot_id)
                                    },
                                )
                                .await
                            }
                            LocalRequest::IssueRemotePairToken {
                                ttl_secs,
                                host_label,
                                role,
                            } => {
                                let current = remote_server.lock().await.clone();
                                let response = remote::handle_issue_pair_token(
                                    current.as_ref(),
                                    boot_id,
                                    ttl_secs,
                                    host_label,
                                    role,
                                );
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::RevokeRemotePeer { selector } => {
                                let current = remote_server.lock().await.clone();
                                let response =
                                    match peer_mounts.unmount_for_peer(&selector).await {
                                        Ok(removed_peer_id) => {
                                            let effective_selector =
                                                removed_peer_id.as_deref().unwrap_or(&selector);
                                            remote::handle_revoke_remote_peer(
                                                current.as_ref(),
                                                &service_manager,
                                                remote_store_override.as_ref(),
                                                boot_id,
                                                effective_selector,
                                            )
                                            .await
                                        }
                                        Err(error) => LocalResponse {
                                            error: Some(error.to_string()),
                                            ..LocalResponse::empty(boot_id)
                                        },
                                    };
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::RemoteStatus => {
                                let response = remote::handle_remote_status(
                                    &remote_server,
                                    remote_store_override.as_ref(),
                                    boot_id,
                                )
                                .await;
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::SetRemoteReachability { enabled, relays } => {
                                let response = remote::handle_set_remote_reachability(
                                    &remote_server,
                                    &service_manager,
                                    &peer_mounts,
                                    remote_store_override.as_ref(),
                                    remote_relay_override.as_ref(),
                                    boot_id,
                                    enabled,
                                    relays,
                                )
                                .await;
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::MountPeer(request) => {
                                let response = peer_mounts::handle_mount_peer(
                                    &peer_mounts,
                                    &service_manager,
                                    boot_id,
                                    request,
                                )
                                .await;
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::UnmountPeer { alias, target_pid } => {
                                let response = peer_mounts::handle_unmount_peer(
                                    &peer_mounts,
                                    boot_id,
                                    &alias,
                                    target_pid,
                                )
                                .await;
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::ListPeerMounts => {
                                let response = peer_mounts::handle_list_peer_mounts(
                                    &peer_mounts,
                                    boot_id,
                                )
                                .await;
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::MountCompanionTerm(request) => {
                                companion_term::handle_mount_companion_term(
                                    &service_manager,
                                    boot_id,
                                    request,
                                    read,
                                    write,
                                )
                                .await
                            }
                            LocalRequest::RefreshCompanionTerm { session_id } => {
                                let response = companion_term::handle_refresh_companion_term(
                                    &service_manager,
                                    boot_id,
                                    &session_id,
                                )
                                .await;
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::RevokeCompanionTerm { reason } => {
                                let response = companion_term::handle_revoke_companion_term(
                                    &service_manager,
                                    boot_id,
                                    reason,
                                )
                                .await;
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::CompanionTermStatus => {
                                let response = companion_term::handle_companion_term_status(
                                    &service_manager,
                                    boot_id,
                                )
                                .await;
                                write_local_response(&mut write, response).await
                            }
                            LocalRequest::ConfirmBrowserHighImpactYield { yield_id, approve } => {
                                let result = service_manager
                                    .fileserver_manager()
                                    .confirm_browser_high_impact_yield(&yield_id, approve)
                                    .await;
                                write_local_response(&mut write, completion(result)).await
                            }
                            LocalRequest::ReleaseBrowserTakeover { tab_id } => {
                                let result = service_manager
                                    .fileserver_manager()
                                    .release_browser_takeover(&tab_id)
                                    .await;
                                write_local_response(&mut write, completion(result)).await
                            }
                        }
                    });
                }
                completed = connections.join_next(), if !connections.is_empty() => {
                    match completed {
                        Some(Ok(Err(error))) => {
                            tracing::warn!(%error, "Alan OS attachment transport failed");
                        }
                        Some(Err(error)) => {
                            tracing::warn!(%error, "Alan OS attachment task failed");
                        }
                        _ => {}
                    }
                }
            }
        }

        self.status.readiness = HostReadiness::Stopping;
        let _ = write_status(&self.paths.status, &self.status);
        service_manager
            .companion_term()
            .revoke_active(
                alan_service_manager::CompanionRevocationReason::ExplicitHostRevoke(
                    "host stopping".to_string(),
                ),
            )
            .await;
        connections.abort_all();
        while connections.join_next().await.is_some() {}
        peer_mounts.unmount_all().await;
        if let Some(server) = remote_server.lock().await.take() {
            server.stop().await;
        }
        let host_mount = service_manager.host_mount();
        let shutdown = match Arc::try_unwrap(service_manager) {
            Ok(manager) => manager.shutdown().await,
            Err(_) => {
                tracing::warn!("ServiceManager had lingering references during Host shutdown");
                Ok(())
            }
        };
        let delivery = if let Some(cow_runtime) = self.cow_runtime.take() {
            cow_runtime
                .flush_on_exit(Some(&host_mount))
                .await
                .map(|_| ())
        } else {
            Ok(())
        };
        if let Some(reified_mounts) = self.reified_mounts.take()
            && let Err(error) = reified_mounts.unmount_all().await
        {
            tracing::warn!(%error, "failed to unmount reified NFS mounts on Host exit");
        }
        remove_owned_file(&self.paths.socket);
        remove_owned_file(&self.paths.status);
        drop(self.singleton);
        shutdown.and(delivery)
    }
}

#[derive(Clone, Debug)]
pub struct LocalAttachment {
    paths: HostEndpointPaths,
}

impl LocalAttachment {
    pub fn new(paths: HostEndpointPaths) -> Self {
        Self { paths }
    }

    pub fn detect() -> Result<Self> {
        Ok(Self::new(HostEndpointPaths::detect()?))
    }

    pub async fn connect(&self) -> Result<AttachedNamespace> {
        self.connect_with_request(LocalRequest::AttachClient, true)
            .await
    }

    /// Starts a local Shell Process and attaches to its Login Namespace.
    pub async fn connect_shell_process(&self) -> Result<AttachedNamespace> {
        self.connect_with_request(LocalRequest::Attach, false).await
    }

    async fn connect_with_request(
        &self,
        request: LocalRequest,
        requires_processless_attachment: bool,
    ) -> Result<AttachedNamespace> {
        tokio::time::timeout(ATTACHMENT_CONNECT_TIMEOUT, async {
            let mut stream = UnixStream::connect(&self.paths.socket)
                .await
                .with_context(|| {
                    format!("attach to Alan OS Host at {}", self.paths.socket.display())
                })?;
            let status = self.paths.read_status()?;
            ensure!(
                status.readiness == HostReadiness::Ready,
                "Alan OS Host is not ready"
            );
            if requires_processless_attachment
                && !status.supports_processless_attachment()
                && self.paths.has_active_host_lock()?
            {
                status.ensure_processless_attachment_supported()?;
            }
            write_local_request(&mut stream, &request).await?;
            let (read, write) = stream.into_split();
            let imported = Arc::new(ImportedFileServer::new(BufReader::new(read), write));
            let root = InProcessTransport::new(imported);
            let shell = alan_shell::Shell::new(root.clone());
            let boot_id = String::from_utf8(shell.cat(BOOT_ID_PATH).await?)?
                .trim()
                .parse::<Uuid>()
                .context("Alan OS namespace boot ID is invalid")?;
            ensure!(
                boot_id == status.boot_id,
                "Host status and namespace boot ID differ"
            );
            ensure!(
                shell.cat(BOOT_STATE_PATH).await? == b"ready\n",
                "Alan OS namespace is not ready"
            );
            shell.ls("/agent/root").await.context("read /agent/root")?;
            Ok(AttachedNamespace {
                boot_id,
                root,
                status,
            })
        })
        .await
        .with_context(|| {
            format!(
                "timed out attaching to Alan OS Host at {}",
                self.paths.socket.display()
            )
        })?
    }
}

async fn serve_namespace_attachment<R, W>(
    namespace: Arc<MountFs>,
    entry: Option<(Arc<alan_service_manager::LocalEntryService>, String)>,
    connection: Option<Arc<()>>,
    read: R,
    write: W,
) -> Result<()>
where
    R: tokio::io::AsyncRead + Send + Unpin + 'static,
    W: tokio::io::AsyncWrite + Unpin,
{
    let result = export_file_server(namespace.clone(), BufReader::new(read), write).await;
    drop(connection); // EOF cleanup must not commit buffered automation writes.
    namespace.clunk_all().await;
    if let Some((local_entry, entry_id)) = entry {
        let _ = local_entry.drain_entry(&entry_id).await;
    }
    result.map_err(Into::into)
}

/// Same-user native Host commands. Raw Host paths never enter the Alan OS namespace.
#[derive(Clone, Debug)]
pub struct HostCommandPlane {
    paths: HostEndpointPaths,
}

impl HostCommandPlane {
    pub fn new(paths: HostEndpointPaths) -> Self {
        Self { paths }
    }

    pub fn detect() -> Result<Self> {
        Ok(Self::new(HostEndpointPaths::detect()?))
    }

    /// Query the live trust posture of the running Root Agent Process.
    pub async fn root_trust_posture(&self) -> Result<alan_agent_engine::TrustPosture> {
        let raw = self
            .call(LocalRequest::RootTrustPosture)
            .await?
            .root_trust_posture
            .context("Host returned no live root_trust_posture")?;
        alan_agent_engine::TrustPosture::from_internal_token(&raw)
            .map_err(|err| anyhow::anyhow!("unrecognized live root_trust_posture `{raw}`: {err}"))
    }

    /// Authenticate and resolve a pending `/mnt/browser` high-impact Yield on the running Host.
    pub async fn confirm_browser_high_impact_yield(
        &self,
        yield_id: &str,
        approve: bool,
    ) -> Result<()> {
        self.call(LocalRequest::ConfirmBrowserHighImpactYield {
            yield_id: yield_id.to_string(),
            approve,
        })
        .await?;
        Ok(())
    }

    /// Authenticate and release an active `/mnt/browser` human takeover lock on the running Host.
    pub async fn release_browser_takeover(&self, tab_id: &str) -> Result<()> {
        self.call(LocalRequest::ReleaseBrowserTakeover {
            tab_id: tab_id.to_string(),
        })
        .await?;
        Ok(())
    }

    async fn call(&self, request: LocalRequest) -> Result<LocalResponse> {
        let status = self.paths.read_status()?;
        ensure!(
            status.readiness == HostReadiness::Ready,
            "Alan OS Host is not ready"
        );
        let mut stream = UnixStream::connect(&self.paths.socket).await?;
        write_local_request(&mut stream, &request).await?;
        let response = read_local_response(&mut stream).await?;
        ensure!(
            response.boot_id == status.boot_id,
            "Host command response belongs to another boot"
        );
        if let Some(error) = response.error.as_deref() {
            anyhow::bail!("{error}");
        }
        Ok(response)
    }
}

pub struct AttachedNamespace {
    pub boot_id: Uuid,
    pub root: InProcessTransport,
    pub status: HostStatus,
}

impl AttachedNamespace {
    pub fn process_reference(&self, pid: u64) -> HostProcessReference {
        HostProcessReference {
            boot_id: self.boot_id,
            pid,
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
pub(crate) fn peer_uid(stream: &UnixStream) -> Result<u32> {
    let mut uid = 0;
    let mut gid = 0;
    // SAFETY: descriptor and both output pointers are valid.
    let result = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    if result == 0 {
        Ok(uid)
    } else {
        Err(std::io::Error::last_os_error()).context("read Unix peer identity")
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn peer_uid(stream: &UnixStream) -> Result<u32> {
    let mut credentials = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: descriptor and the buffer/length pair are valid.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut credentials as *mut libc::ucred).cast(),
            &mut length,
        )
    };
    if result == 0 {
        Ok(credentials.uid)
    } else {
        Err(std::io::Error::last_os_error()).context("read Unix peer credentials")
    }
}

pub async fn run_host_process() -> Result<()> {
    crate::installation::validate_current_invocation()?;
    let _installation_access = crate::installation::InstallationPaths::detect()?.access()?;
    let paths = HostEndpointPaths::canonical()?;
    let config = HostBootConfig::product()?;
    let host = AlanOsHost::boot(config, paths).await?;
    host.serve_until(shutdown_signal()).await
}

/// Request whole-system shutdown after proving the status file and namespace
/// describe the same live boot.
pub async fn request_host_stop(paths: &HostEndpointPaths) -> Result<HostStatus> {
    let mut status = paths.read_status()?;
    let attachment = LocalAttachment::new(paths.clone())
        .connect_shell_process()
        .await?;
    ensure!(
        attachment.boot_id == status.boot_id,
        "refusing to stop a Host whose boot identity changed"
    );
    let pid = i32::try_from(status.pid).context("Host pid does not fit platform pid_t")?;
    // SAFETY: kill is called with a validated positive pid and SIGTERM.
    let result = unsafe { libc::kill(pid, libc::SIGTERM) };
    if result != 0 {
        return Err(std::io::Error::last_os_error()).context("request Alan OS Host shutdown");
    }
    status.readiness = HostReadiness::Stopping;
    Ok(status)
}

async fn shutdown_signal() {
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(mut terminate) => {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = terminate.recv() => {},
            }
        }
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

#[cfg(test)]
#[path = "local/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "local_regression_tests.rs"]
mod local_regression_tests;
