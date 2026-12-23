//! Unified `Workstation Host` `aP` attachment surface backed by a real [`AlanOsHost`].
//!
//! Boots an `AlanOsHost` on the Workstation's `HostEndpointPaths`, exposing the real
//! Root Agent Process (`/proc/root_agent`, `/agent/root`, `/mnt/branch`, `HostCommandPlane`),
//! `/srv/workstation`, the quiescable persistent `/mnt/personal` private disk tree, and
//! the optional read-only Two-Layer Secret Guard `/mnt/workstation` host projection.
//!
//! Because this uses [`AlanOsHost`] directly, `LocalAttachment`, `alan attach --workstation`,
//! `alan ns`, `alan host mount promote`, and `Alan.app` share the exact same `aP` contract.

use std::path::Path;
use std::sync::Arc;

use alan_ap::reference::MemFs;
use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat};
use alan_hostfs::{HostDirAccess, HostDirFs};
use alan_kernel::Access;
use anyhow::{Context, Result};
use async_trait::async_trait;
use tokio::sync::{RwLock, RwLockWriteGuard, oneshot};
use tokio::task::JoinHandle;

use crate::boot::HostBootConfig;
use crate::local::{AlanOsHost, HostEndpointPaths, HostOwnerKind, HostStatus};
use crate::paths::SystemStorePaths;

use super::host_projection::GuardedHostProjection;
use super::substrate::VmBackendKind;

/// Wrapper around [`HostDirFs`] for `/mnt/personal` that shares a read lock across active
/// `aP` operations so online VM snapshots can acquire an exclusive write lock and drain
/// in-flight `/mnt/personal` mutations before cloning `disk/`.
struct QuiescablePersonalFs {
    inner: Arc<HostDirFs>,
    quiesce_gate: Arc<RwLock<()>>,
}

impl QuiescablePersonalFs {
    fn new(inner: Arc<HostDirFs>) -> (Self, Arc<RwLock<()>>) {
        let gate = Arc::new(RwLock::new(()));
        (
            Self {
                inner,
                quiesce_gate: gate.clone(),
            },
            gate,
        )
    }
}

#[async_trait]
impl FileServer for QuiescablePersonalFs {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.walk(fid, newfid, names).await
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.open(fid, mode).await
    }

    async fn create(
        &self,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.create(fid, newfid, name, kind).await
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.read(fid, offset, count).await
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.write(fid, offset, data).await
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.stat(fid).await
    }

    async fn remove(&self, fid: Fid) -> Result<(), ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.remove(fid).await
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.clunk(fid).await
    }
}

/// Live `AlanOsHost` attachment endpoint owned by one running Local Persistent VM Workstation.
pub(crate) struct WorkstationApEndpoint {
    paths: HostEndpointPaths,
    status: HostStatus,
    root_pid: alan_kernel::Pid,
    host_mount: Arc<alan_service_manager::HostMountService>,
    personal_tree: Arc<HostDirFs>,
    quiesce_gate: Arc<RwLock<()>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    server_task: Option<JoinHandle<Result<()>>>,
}

impl WorkstationApEndpoint {
    /// Boot a real [`AlanOsHost`] at `paths` with `/srv/workstation`, quiescable `/mnt/personal`,
    /// and optional guarded read-only `/mnt/workstation`.
    #[allow(
        clippy::too_many_arguments,
        reason = "bundles explicit workstation identity, paths, projection, and boot config"
    )]
    pub(crate) async fn start(
        paths: HostEndpointPaths,
        workstation_store: SystemStorePaths,
        workstation_name: &str,
        backend: VmBackendKind,
        vm_id: &str,
        personal_dir: &Path,
        host_projection: Option<&GuardedHostProjection>,
        boot_config_override: Option<HostBootConfig>,
    ) -> Result<Self> {
        let personal_tree = Arc::new(
            HostDirFs::new(personal_dir, HostDirAccess::ReadWrite).map_err(|code| {
                anyhow::anyhow!(
                    "export workstation personal directory {}: {code:?}",
                    personal_dir.display()
                )
            })?,
        );
        let (quiescable_personal, quiesce_gate) = QuiescablePersonalFs::new(personal_tree.clone());

        let workstation_meta = serde_json::to_vec_pretty(&serde_json::json!({
            "name": workstation_name,
            "placement": "local_vm",
            "backend": backend.as_str(),
            "vm_id": vm_id,
            "host_projection_enabled": host_projection.is_some(),
            "host_projection_mount": host_projection.map(GuardedHostProjection::mount_point),
        }))
        .context("serialize workstation aP metadata")?;

        let mut config = match boot_config_override {
            Some(cfg) => cfg,
            None => HostBootConfig::product_with_app_options(false, Some(workstation_store), None)?,
        };
        config = config
            .with_owner_kind(HostOwnerKind::Headless)
            .with_namespace_mount(
                "/srv/workstation",
                Arc::new(MemFs::with_read_only_files([
                    ("status.json".to_string(), workstation_meta),
                    ("placement".to_string(), b"local_vm\n".to_vec()),
                ])),
                Access::ReadOnly,
            )
            .with_namespace_mount(
                "/mnt/personal",
                Arc::new(quiescable_personal),
                Access::ReadWrite,
            );
        if let Some(projection) = host_projection {
            config = config.with_namespace_mount(
                projection.mount_point(),
                projection.file_server(),
                Access::ReadOnly,
            );
        }

        let host = AlanOsHost::boot(config, paths.clone()).await?;
        let status = host.status().clone();
        let root_pid = host.root_pid();
        let host_mount = host.host_mount_service();

        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let server_task = tokio::spawn(async move {
            host.serve_until(async move {
                let _ = shutdown_rx.await;
            })
            .await
        });

        Ok(Self {
            paths,
            status,
            root_pid,
            host_mount,
            personal_tree,
            quiesce_gate,
            shutdown_tx: Some(shutdown_tx),
            server_task: Some(server_task),
        })
    }

    pub(crate) fn paths(&self) -> &HostEndpointPaths {
        &self.paths
    }

    pub(crate) fn status(&self) -> &HostStatus {
        &self.status
    }

    #[cfg(test)]
    pub(crate) fn root_pid(&self) -> alan_kernel::Pid {
        self.root_pid
    }

    #[cfg(test)]
    pub(crate) fn host_mount_service(&self) -> Arc<alan_service_manager::HostMountService> {
        self.host_mount.clone()
    }

    /// Acquire exclusive quiesce lock over `/mnt/personal` `aP` operations so online snapshots
    /// never tear mid-write.
    pub(crate) async fn quiesce_personal(&self) -> RwLockWriteGuard<'_, ()> {
        let _ = (self.root_pid, &self.host_mount);
        self.quiesce_gate.write().await
    }

    pub(crate) async fn stop(mut self) {
        self.personal_tree.revoke();
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.server_task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for WorkstationApEndpoint {
    fn drop(&mut self) {
        self.personal_tree.revoke();
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.server_task.take() {
            task.abort();
        }
        crate::local::endpoint::remove_owned_file(&self.paths.socket);
        crate::local::endpoint::remove_owned_file(&self.paths.status);
    }
}
