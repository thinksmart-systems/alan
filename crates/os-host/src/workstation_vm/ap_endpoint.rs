//! Unified `Workstation Host` `aP` attachment surface for Local Persistent VM Workstations.
//!
//! Publishes the exact `HostEndpointPaths` (`namespace.ap.sock`, `host.json`, `host.lock`)
//! wire contract consumed by [`crate::LocalAttachment::connect`], `alan attach`, `alan ns`,
//! and `Alan.app`, so Local Host-Native, Local Persistent VM, and Remote Iroh Workstations
//! share one client attachment contract.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use alan_ap::reference::MemFs;
use alan_ap::{InProcessTransport, export_file_server};
use alan_hostfs::{HostDirAccess, HostDirFs};
use alan_kernel::{Access, LiveNamespace, MountFs, Namespace};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::local::endpoint::{
    HostEndpointPaths, HostOwnerKind, HostReadiness, HostStatus, LOCAL_ATTACHMENT_PROTOCOL_VERSION,
    STATUS_VERSION, SingletonLock, current_uid, remove_owned_file, remove_stale_owned_file,
    verify_owned_private_file, write_status,
};
use crate::local::peer_uid;

use super::host_projection::GuardedHostProjection;
use super::substrate::VmBackendKind;

const MAX_ATTACH_HEADER_BYTES: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum WorkstationAttachRequest {
    Attach,
    AttachClient,
}

/// Live `aP` attachment server binding `HostEndpointPaths` for a booted Local VM Workstation.
pub(crate) struct WorkstationApEndpoint {
    paths: HostEndpointPaths,
    status: HostStatus,
    namespace: LiveNamespace,
    personal_tree: Arc<HostDirFs>,
    shutdown_tx: watch::Sender<bool>,
    server_task: Option<JoinHandle<()>>,
    _singleton: SingletonLock,
}

impl WorkstationApEndpoint {
    /// Start the unified `aP` attachment endpoint at `paths`.
    pub(crate) fn start(
        paths: HostEndpointPaths,
        workstation_name: &str,
        backend: VmBackendKind,
        vm_id: &str,
        personal_dir: &Path,
        host_projection: Option<&GuardedHostProjection>,
    ) -> Result<Self> {
        paths.prepare_private_root()?;
        let singleton = SingletonLock::acquire(&paths.lock)?;
        remove_stale_owned_file(&paths.socket)?;
        remove_stale_owned_file(&paths.status)?;

        let boot_id = Uuid::new_v4();
        let personal_tree = Arc::new(
            HostDirFs::new(personal_dir, HostDirAccess::ReadWrite).map_err(|code| {
                anyhow::anyhow!(
                    "export workstation personal directory {}: {code:?}",
                    personal_dir.display()
                )
            })?,
        );

        let namespace = LiveNamespace::new(Namespace::new());
        namespace.mount(
            "/proc/host",
            InProcessTransport::new(Arc::new(MemFs::with_read_only_files([
                ("boot_id".to_string(), format!("{boot_id}\n").into_bytes()),
                ("state".to_string(), b"ready\n".to_vec()),
                ("placement".to_string(), b"local_vm\n".to_vec()),
            ]))),
            Access::ReadOnly,
        );

        let workstation_meta = serde_json::to_vec_pretty(&serde_json::json!({
            "name": workstation_name,
            "placement": "local_vm",
            "backend": backend.as_str(),
            "vm_id": vm_id,
            "boot_id": boot_id,
            "host_projection_enabled": host_projection.is_some(),
            "host_projection_mount": host_projection.map(GuardedHostProjection::mount_point),
        }))
        .context("serialize workstation aP metadata")?;
        namespace.mount(
            "/srv/workstation",
            InProcessTransport::new(Arc::new(MemFs::with_read_only_files([
                ("status.json".to_string(), workstation_meta),
                ("placement".to_string(), b"local_vm\n".to_vec()),
            ]))),
            Access::ReadOnly,
        );

        namespace.mount(
            "/agent/root",
            InProcessTransport::new(Arc::new(MemFs::with_read_only_files([
                ("status".to_string(), b"ready\n".to_vec()),
                ("placement".to_string(), b"local_vm\n".to_vec()),
            ]))),
            Access::ReadOnly,
        );

        namespace.mount(
            "/mnt/personal",
            InProcessTransport::new(personal_tree.clone()),
            Access::ReadWrite,
        );

        if let Some(projection) = host_projection {
            namespace.mount(
                projection.mount_point(),
                projection.file_tree(),
                Access::ReadOnly,
            );
        }

        let listener = UnixListener::bind(&paths.socket).with_context(|| {
            format!(
                "bind Local VM Workstation aP attachment socket {}",
                paths.socket.display()
            )
        })?;
        std::fs::set_permissions(&paths.socket, std::fs::Permissions::from_mode(0o600))?;
        verify_owned_private_file(&paths.socket, true)?;

        let status = HostStatus {
            version: STATUS_VERSION,
            local_attachment_protocol_version: LOCAL_ATTACHMENT_PROTOCOL_VERSION,
            boot_id,
            pid: std::process::id(),
            owner_kind: HostOwnerKind::Headless,
            root_trust_posture: None,
            readiness: HostReadiness::Ready,
            socket: paths.socket.clone(),
        };
        write_status(&paths.status, &status)?;

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let serve_ns = namespace.clone();
        let server_task = tokio::spawn(async move {
            let mut active = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else {
                            break;
                        };
                        match peer_uid(&stream) {
                            Ok(uid) if uid == current_uid() => {}
                            _ => {
                                tracing::warn!("rejected foreign-uid workstation aP attachment");
                                continue;
                            }
                        }
                        let ns = serve_ns.clone();
                        active.spawn(async move {
                            if let Err(err) = handle_attachment_stream(ns, stream, boot_id).await {
                                tracing::debug!(%err, "workstation aP attachment stream ended");
                            }
                        });
                    }
                    _ = active.join_next(), if !active.is_empty() => {}
                }
            }
            active.abort_all();
            while active.join_next().await.is_some() {}
        });

        Ok(Self {
            paths,
            status,
            namespace,
            personal_tree,
            shutdown_tx,
            server_task: Some(server_task),
            _singleton: singleton,
        })
    }

    pub(crate) fn paths(&self) -> &HostEndpointPaths {
        &self.paths
    }

    pub(crate) fn status(&self) -> &HostStatus {
        &self.status
    }

    pub(crate) async fn stop(mut self) {
        self.status.readiness = HostReadiness::Stopping;
        let _ = write_status(&self.paths.status, &self.status);
        self.personal_tree.revoke();
        self.namespace.unmount("/mnt/personal");
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.server_task.take() {
            let _ = task.await;
        }
        remove_owned_file(&self.paths.socket);
        remove_owned_file(&self.paths.status);
    }
}

impl Drop for WorkstationApEndpoint {
    fn drop(&mut self) {
        self.personal_tree.revoke();
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.server_task.take() {
            task.abort();
        }
        remove_owned_file(&self.paths.socket);
        remove_owned_file(&self.paths.status);
    }
}

async fn handle_attachment_stream(
    namespace: LiveNamespace,
    stream: tokio::net::UnixStream,
    boot_id: Uuid,
) -> Result<()> {
    let (mut read, mut write) = stream.into_split();
    let len = read.read_u32().await? as usize;
    ensure!(
        len <= MAX_ATTACH_HEADER_BYTES,
        "workstation attach header exceeds size limit"
    );
    let mut header = vec![0u8; len];
    read.read_exact(&mut header).await?;
    match serde_json::from_slice::<WorkstationAttachRequest>(&header) {
        Ok(WorkstationAttachRequest::Attach | WorkstationAttachRequest::AttachClient) => {
            let mount_fs = Arc::new(MountFs::from_live_namespace(namespace));
            let result = export_file_server(mount_fs.clone(), BufReader::new(read), write).await;
            mount_fs.clunk_all().await;
            result.map_err(Into::into)
        }
        Err(_) => {
            let err_payload = serde_json::to_vec(&serde_json::json!({
                "boot_id": boot_id,
                "grant": null,
                "error": "operation is unsupported on this Local VM Workstation endpoint",
            }))?;
            write.write_u32(err_payload.len() as u32).await?;
            write.write_all(&err_payload).await?;
            Ok(())
        }
    }
}
