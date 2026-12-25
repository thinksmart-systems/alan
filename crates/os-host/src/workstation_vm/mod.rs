//! Dual-Volume Persistent Local VM Workstation Backend (ADR-0073 Phase B).
//!
//! Provides a persistent, snapshottable, rollbackable Mode B Local VM Workstation
//! reusing ADR-0067's `apple/container` (macOS Apple Silicon) and Linux KVM /
//! `libkrun` substrate behind Alan's unified `Workstation Host` `aP` attachment
//! surface (`AlanOsHost` -> `LocalAttachment` -> `AttachedNamespace`).
//!
//! Storage invariants:
//! - Managed sparse private virtual disk (`disk/image/private.img`), persistent
//!   personal/cache/browser data (`disk/data/`), and snapshots live strictly under
//!   `System Store/workstations/<name>/` — never inside any Host project directory.
//! - Optional Host projection is strictly read-only over `aP`/`vsock` through
//!   `HostDirFs` + `HostDirPolicy` Two-Layer Secret Guard (PR #1531).
//! - Mutations targeting Host repositories run in isolated CoW clones and apply
//!   back only after explicit Host review (`CowWorkspaceManager` + `HostCommandPlane`).

mod ap_endpoint;
mod apple_scripts;
pub mod disk;
pub mod host_projection;
mod mount_adapter;
#[cfg(any(test, feature = "test-utils"))]
mod simulated_substrate;
pub mod substrate;
mod substrate_apple;
mod substrate_linux;

#[cfg(test)]
mod apple_substrate_tests;
#[cfg(test)]
mod disk_tests;
#[cfg(test)]
mod execution_tests;
#[cfg(test)]
mod tests;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[cfg(any(test, feature = "test-utils"))]
use crate::boot::HostBootConfig;
use crate::local::{AttachedNamespace, HostEndpointPaths, LocalAttachment, request_host_stop};
use crate::paths::{SystemStorePaths, validate_store_segment};

use ap_endpoint::WorkstationApEndpoint;
pub use disk::{
    DEFAULT_DISK_SIZE_BYTES, DiskCloneBacking, DiskUsage, MAX_DISK_SIZE_BYTES, MIN_DISK_SIZE_BYTES,
    WorkstationDiskLayout, WorkstationLock, WorkstationSnapshotRecord,
};
pub use host_projection::{
    DEFAULT_HOST_PROJECTION_MOUNT, GuardedHostProjection, HostProjectionConfig,
    ProjectionBridgeMode,
};
#[cfg(any(test, feature = "test-utils"))]
pub use simulated_substrate::SimulatedVmSubstrate;
pub use substrate::{
    AppleContainerSubstrate, LibkrunKvmSubstrate, UnavailableVmSubstrate, VmBackendKind,
    VmBackendProbe, VmExecOutput, VmInstanceHandle, VmLaunchSpec, VmSubstrate,
    detect_platform_substrate,
};

/// Default Workstation name when omitted in CLI or configuration.
pub const DEFAULT_WORKSTATION_NAME: &str = "default";
/// Default virtual CPU count for a Local VM Workstation.
pub const DEFAULT_VM_CPUS: u8 = 2;
/// Default guest memory in MiB for a Local VM Workstation.
pub const DEFAULT_VM_MEMORY_MIB: u32 = 2048;

const STATE_FILE: &str = "state.json";
const PROJECTION_SOCKET_FILE: &str = "projection.ap.sock";

/// Unified `Workstation Host` placement backend kind (ADR-0073).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkstationPlacement {
    LocalHostNative,
    LocalVm,
    RemoteIroh,
}

/// Lifecycle state of a managed Local Persistent VM Workstation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkstationLifecycleState {
    Stopped,
    Running,
}

#[cfg(any(test, feature = "test-utils"))]
type HostBootFactory = Arc<dyn Fn() -> Result<HostBootConfig> + Send + Sync>;

/// Configuration used to boot or initialize a Local Persistent VM Workstation.
#[derive(Clone)]
pub struct WorkstationBootConfig {
    pub name: String,
    pub disk_size_bytes: u64,
    pub cpus: u8,
    pub memory_mib: u32,
    pub host_projection: Option<HostProjectionConfig>,
    pub runtime_dir: Option<PathBuf>,
    pub network_enabled: bool,
    #[cfg(any(test, feature = "test-utils"))]
    host_boot_factory: Option<HostBootFactory>,
}

impl std::fmt::Debug for WorkstationBootConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkstationBootConfig")
            .field("name", &self.name)
            .field("disk_size_bytes", &self.disk_size_bytes)
            .field("cpus", &self.cpus)
            .field("memory_mib", &self.memory_mib)
            .field("host_projection", &self.host_projection)
            .field("runtime_dir", &self.runtime_dir)
            .field("network_enabled", &self.network_enabled)
            .finish_non_exhaustive()
    }
}

impl Default for WorkstationBootConfig {
    fn default() -> Self {
        Self {
            name: DEFAULT_WORKSTATION_NAME.to_string(),
            disk_size_bytes: DEFAULT_DISK_SIZE_BYTES,
            cpus: DEFAULT_VM_CPUS,
            memory_mib: DEFAULT_VM_MEMORY_MIB,
            host_projection: None,
            runtime_dir: None,
            network_enabled: false,
            #[cfg(any(test, feature = "test-utils"))]
            host_boot_factory: None,
        }
    }
}

impl WorkstationBootConfig {
    /// Construct a boot config for `name` with standard sparse disk and resource defaults.
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    /// Enable the optional Host-side Secret-Guard-filtered read-only host projection.
    pub fn with_host_projection(mut self, projection: HostProjectionConfig) -> Self {
        self.host_projection = Some(projection);
        self
    }

    /// Override the logical sparse virtual disk size in bytes.
    pub fn with_disk_size_bytes(mut self, bytes: u64) -> Self {
        self.disk_size_bytes = bytes;
        self
    }

    /// Override the runtime directory hosting the `HostEndpointPaths` `aP` socket.
    pub fn with_runtime_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.runtime_dir = Some(dir.into());
        self
    }

    /// Inject a deterministic [`HostBootConfig`] factory for hermetic tests (e.g. ephemeral
    /// `AlanOsHost` with `MockLlmProvider` + `CowWorkspaceManager`).
    #[cfg(any(test, feature = "test-utils"))]
    pub fn with_host_boot_factory(
        mut self,
        factory: impl Fn() -> Result<HostBootConfig> + Send + Sync + 'static,
    ) -> Self {
        self.host_boot_factory = Some(Arc::new(factory));
        self
    }

    fn build_host_boot_config(&self) -> Result<Option<crate::boot::HostBootConfig>> {
        #[cfg(any(test, feature = "test-utils"))]
        if let Some(factory) = &self.host_boot_factory {
            return Ok(Some(factory()?));
        }
        Ok(None)
    }

    fn validate(&self) -> Result<()> {
        validate_store_segment("workstation name", &self.name)?;
        disk::validate_disk_size(self.disk_size_bytes)?;
        ensure!(
            (1..=16).contains(&self.cpus),
            "workstation vCPU count {} out of range (1..=16)",
            self.cpus
        );
        ensure!(
            (256..=65_536).contains(&self.memory_mib),
            "workstation memory {} MiB out of range (256..=65536)",
            self.memory_mib
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedWorkstationState {
    name: String,
    disk_size_bytes: u64,
    cpus: u8,
    memory_mib: u32,
    network_enabled: bool,
    vm_id: String,
    backend: VmBackendKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    boot_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    endpoint_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host_projection_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host_projection_mount: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_snapshot: Option<String>,
    updated_at_ms: u128,
}

/// Observable status of one Local Persistent VM Workstation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkstationStatus {
    pub name: String,
    pub placement: WorkstationPlacement,
    pub backend: VmBackendKind,
    pub backend_available: bool,
    pub backend_detail: String,
    pub state: WorkstationLifecycleState,
    pub provisioned: bool,
    pub vm_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<PathBuf>,
    pub disk_dir: PathBuf,
    /// Sparse logical capacity of `disk/image/private.img`.
    pub disk_image_logical_bytes: u64,
    /// Physical allocated bytes backing `disk/image/private.img`.
    pub disk_image_allocated_bytes: u64,
    /// Actual byte total stored inside persistent `disk/data/` (`personal/`, `cache/`, `browser-profile/`).
    pub personal_data_bytes: u64,
    pub personal_file_count: usize,
    pub host_projection_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_projection_mount: Option<String>,
    pub snapshots: Vec<WorkstationSnapshotRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_snapshot: Option<String>,
}

/// Host-side manager for Dual-Volume Persistent Local VM Workstations.
#[derive(Clone)]
pub struct WorkstationVmManager {
    system_store: SystemStorePaths,
    substrate: Arc<dyn VmSubstrate>,
}

impl WorkstationVmManager {
    /// Create a manager backed by the canonical platform VM substrate (`apple/container` or Linux KVM).
    pub fn new(system_store: SystemStorePaths) -> Self {
        Self {
            system_store,
            substrate: detect_platform_substrate(),
        }
    }

    /// Create a manager backed by the canonical platform System Store and platform VM substrate.
    pub fn detect() -> Result<Self> {
        Ok(Self::new(SystemStorePaths::detect()?))
    }

    /// Create a manager with an explicit [`VmSubstrate`] implementation.
    pub fn with_substrate(system_store: SystemStorePaths, substrate: Arc<dyn VmSubstrate>) -> Self {
        Self {
            system_store,
            substrate,
        }
    }

    /// Underlying `SystemStorePaths` owning `System Store/workstations/`.
    pub fn system_store(&self) -> &SystemStorePaths {
        &self.system_store
    }

    /// Probe the configured virtualization substrate availability.
    pub fn probe_backend(&self) -> VmBackendProbe {
        self.substrate.probe()
    }

    /// Resolve the managed disk layout inside `System Store/workstations/<name>/`.
    pub fn disk_layout(&self, name: &str) -> Result<WorkstationDiskLayout> {
        let root = self.system_store.workstation(name)?;
        Ok(WorkstationDiskLayout::from_root(root))
    }

    /// Inspect current status, storage usage, live endpoint, and snapshots for `name`.
    pub fn status(&self, name: &str) -> Result<WorkstationStatus> {
        let layout = self.disk_layout(name)?;
        let probe = self.substrate.probe();
        let persisted = read_persisted_state(&layout.root)?;
        let provisioned = layout.disk_dir.is_dir() && layout.image_path.is_file();
        let usage = if provisioned {
            layout.measure_usage()?
        } else {
            DiskUsage::default()
        };
        let snapshots = layout.list_snapshots()?;

        let live_status = persisted
            .as_ref()
            .and_then(|st| st.endpoint_dir.as_deref())
            .and_then(|dir| HostEndpointPaths::from_endpoint_dir(dir).ok())
            .and_then(|paths| paths.probe_live_host().ok().flatten());

        let (state, boot_id, host_pid, endpoint_dir, socket) = match live_status {
            Some(live) => {
                let ep_dir = persisted.as_ref().and_then(|st| st.endpoint_dir.clone());
                (
                    WorkstationLifecycleState::Running,
                    Some(live.boot_id),
                    Some(live.pid),
                    ep_dir,
                    Some(live.socket),
                )
            }
            None => (WorkstationLifecycleState::Stopped, None, None, None, None),
        };

        let (vm_id, host_projection_enabled, host_projection_mount, last_snapshot) =
            match &persisted {
                Some(st) => (
                    st.vm_id.clone(),
                    st.host_projection_mount.is_some(),
                    st.host_projection_mount.clone(),
                    st.last_snapshot.clone(),
                ),
                None => (
                    default_vm_id(name),
                    false,
                    None,
                    snapshots.last().map(|s| s.id.clone()),
                ),
            };

        Ok(WorkstationStatus {
            name: name.to_string(),
            placement: WorkstationPlacement::LocalVm,
            backend: probe.backend,
            backend_available: probe.available,
            backend_detail: probe.detail,
            state,
            provisioned,
            vm_id,
            boot_id,
            host_pid,
            endpoint_dir,
            socket,
            disk_dir: layout.disk_dir,
            disk_image_logical_bytes: usage.disk_image_logical_bytes,
            disk_image_allocated_bytes: usage.disk_image_allocated_bytes,
            personal_data_bytes: usage.personal_data_bytes,
            personal_file_count: usage.personal_file_count,
            host_projection_enabled,
            host_projection_mount,
            snapshots,
            last_snapshot,
        })
    }

    /// Resolve the live [`HostEndpointPaths`] for a running Workstation VM so clients can
    /// attach over the unified `aP` contract (`LocalAttachment::new(paths).connect()`).
    pub fn running_endpoint_paths(&self, name: &str) -> Result<HostEndpointPaths> {
        let st = self.status(name)?;
        ensure!(
            st.state == WorkstationLifecycleState::Running,
            "Local VM Workstation `{name}` is not running; start it with `alan workstation boot`"
        );
        let dir = st
            .endpoint_dir
            .context("running workstation status is missing endpoint_dir")?;
        HostEndpointPaths::from_endpoint_dir(&dir)
    }

    /// Attach to a running Local Persistent VM Workstation over the unified `aP` surface.
    ///
    /// Uses the identical [`LocalAttachment`] -> [`AttachedNamespace`] client contract as
    /// Local Host-Native Workstations.
    pub async fn attach(&self, name: &str) -> Result<AttachedNamespace> {
        let paths = self.running_endpoint_paths(name)?;
        LocalAttachment::new(paths).connect().await
    }

    /// Boot (or initialize and boot) a Local Persistent VM Workstation.
    ///
    /// Fails closed if the workstation is already running or if no qualified VM substrate
    /// is available. Never stores VM disks inside Host project directories.
    pub async fn boot(&self, config: WorkstationBootConfig) -> Result<RunningWorkstationVm> {
        config.validate()?;
        let probe = self.substrate.probe();
        ensure!(
            probe.available,
            "cannot boot Local VM Workstation `{}`: {}",
            config.name,
            probe.detail
        );

        let layout = self.disk_layout(&config.name)?;
        let lock = layout.try_acquire_lock()?;
        layout.ensure_provisioned(config.disk_size_bytes)?;

        let (handle, projection, ap_endpoint) =
            Box::pin(self.start_live_layers(&config, &layout)).await?;

        Ok(RunningWorkstationVm {
            manager: self.clone(),
            config,
            layout,
            handle: Some(handle),
            projection,
            ap_endpoint: Some(ap_endpoint),
            _lock: lock,
        })
    }

    async fn start_live_layers(
        &self,
        config: &WorkstationBootConfig,
        layout: &WorkstationDiskLayout,
    ) -> Result<(
        VmInstanceHandle,
        Option<GuardedHostProjection>,
        WorkstationApEndpoint,
    )> {
        let endpoint_dir =
            resolve_runtime_endpoint_dir(&config.name, config.runtime_dir.as_deref())?;
        let endpoint_paths = HostEndpointPaths::from_endpoint_dir(&endpoint_dir)?;
        endpoint_paths.prepare_private_root()?;

        let bridge_mode = self.substrate.projection_bridge_mode();
        let projection = match &config.host_projection {
            Some(proj_cfg) => {
                let proj_sock = endpoint_dir.join(PROJECTION_SOCKET_FILE);
                Some(GuardedHostProjection::start(
                    proj_cfg,
                    proj_sock,
                    bridge_mode,
                )?)
            }
            None => None,
        };

        let vm_id = default_vm_id(&config.name);
        let launch_spec = VmLaunchSpec {
            workstation_name: config.name.clone(),
            workstation_root: layout.root.clone(),
            vm_id: vm_id.clone(),
            runtime_dir: endpoint_dir.clone(),
            disk_image_path: layout.image_path.clone(),
            personal_dir: layout.personal_dir.clone(),
            cache_dir: layout.cache_dir.clone(),
            browser_profile_dir: layout.browser_profile_dir.clone(),
            rootfs_dir: layout.rootfs_dir.clone(),
            projection_ap_socket: projection.as_ref().map(|p| p.socket_path().to_path_buf()),
            projection_mount_point: projection.as_ref().map(|p| p.mount_point().to_string()),
            cpus: config.cpus,
            memory_mib: config.memory_mib,
            network_enabled: config.network_enabled,
        };

        let handle = match self.substrate.start(&launch_spec).await {
            Ok(handle) => handle,
            Err(err) => {
                if let Some(proj) = projection {
                    proj.revoke_and_stop().await;
                }
                return Err(err);
            }
        };

        let ws_state_store = SystemStorePaths::from_root(&layout.root.join("alan-state"))?;
        let boot_override = match config.build_host_boot_config() {
            Ok(cfg) => cfg,
            Err(err) => {
                let _ = self.substrate.stop(&handle).await;
                if let Some(proj) = projection {
                    proj.revoke_and_stop().await;
                }
                return Err(err);
            }
        };

        let ap_endpoint = match Box::pin(WorkstationApEndpoint::start(
            endpoint_paths,
            ws_state_store,
            &config.name,
            self.substrate.clone(),
            handle.clone(),
            &layout.personal_dir,
            projection.as_ref(),
            boot_override,
        ))
        .await
        {
            Ok(endpoint) => endpoint,
            Err(err) => {
                let _ = self.substrate.stop(&handle).await;
                if let Some(proj) = projection {
                    proj.revoke_and_stop().await;
                }
                return Err(err);
            }
        };

        let persisted = PersistedWorkstationState {
            name: config.name.clone(),
            disk_size_bytes: config.disk_size_bytes,
            cpus: config.cpus,
            memory_mib: config.memory_mib,
            network_enabled: config.network_enabled,
            vm_id,
            backend: handle.backend,
            boot_id: Some(ap_endpoint.status().boot_id),
            host_pid: Some(ap_endpoint.status().pid),
            endpoint_dir: Some(ap_endpoint.paths().root.clone()),
            host_projection_root: projection.as_ref().map(|p| p.host_root().to_path_buf()),
            host_projection_mount: projection.as_ref().map(|p| p.mount_point().to_string()),
            last_snapshot: read_persisted_state(&layout.root)?.and_then(|prev| prev.last_snapshot),
            updated_at_ms: disk::now_ms(),
        };
        if let Err(err) = write_persisted_state(&layout.root, &persisted) {
            ap_endpoint.stop().await;
            let _ = self.substrate.stop(&handle).await;
            if let Some(proj) = projection {
                proj.revoke_and_stop().await;
            }
            return Err(err);
        }

        Ok((handle, projection, ap_endpoint))
    }

    /// Request graceful shutdown of a running Local VM Workstation supervisor process.
    pub async fn stop(&self, name: &str) -> Result<WorkstationStatus> {
        let layout = self.disk_layout(name)?;
        let st = self.status(name)?;
        if st.state == WorkstationLifecycleState::Stopped {
            return Ok(st);
        }
        let endpoint_dir = st
            .endpoint_dir
            .context("running workstation status is missing endpoint_dir")?;
        let paths = HostEndpointPaths::from_endpoint_dir(&endpoint_dir)?;
        request_host_stop(&paths).await?;

        // Allow sufficient budget for graceful guest quiesce, Apple container rootfs capture, and
        // clean hypervisor shutdown without falsely timing out mid-capture.
        let stop_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(90);
        while tokio::time::Instant::now() < stop_deadline {
            if !paths.has_active_host_lock()? && !layout.is_locked()? {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        ensure!(
            !layout.is_locked()?,
            "Local VM Workstation `{name}` did not stop within ninety seconds"
        );
        self.status(name)
    }

    /// Create an offline atomic CoW snapshot of a stopped Local VM Workstation's private disk.
    pub fn snapshot(
        &self,
        name: &str,
        snapshot_id: &str,
        note: Option<String>,
    ) -> Result<WorkstationSnapshotRecord> {
        validate_store_segment("workstation name", name)?;
        validate_store_segment("snapshot id", snapshot_id)?;
        let layout = self.disk_layout(name)?;
        let _lock = layout.try_acquire_lock().context(
            "stop the running workstation (`alan workstation stop`) before taking an offline snapshot",
        )?;
        substrate::ensure_offline_snapshot_rootfs_fresh(&layout.root, &layout.rootfs_dir)?;
        let record = layout.create_snapshot(snapshot_id, note)?;
        update_last_snapshot(&layout.root, Some(record.id.clone()))?;
        Ok(record)
    }

    /// Roll back a stopped Local VM Workstation's private disk to `snapshot_id`.
    ///
    /// Fails closed if the workstation is currently running. Leaves primary-Host files
    /// outside `System Store/workstations/<name>/` completely untouched.
    pub fn rollback(&self, name: &str, snapshot_id: &str) -> Result<WorkstationStatus> {
        validate_store_segment("workstation name", name)?;
        validate_store_segment("snapshot id", snapshot_id)?;
        let layout = self.disk_layout(name)?;
        let _lock = layout.try_acquire_lock().context(
            "stop the running workstation (`alan workstation stop`) before rolling back",
        )?;
        layout.rollback_to_snapshot(snapshot_id)?;
        substrate::invalidate_apple_container_generation(&layout.root);
        update_last_snapshot(&layout.root, Some(snapshot_id.to_string()))?;
        self.status(name)
    }

    /// Reset a stopped Local VM Workstation's private disk to a fresh empty sparse volume.
    pub async fn reset(
        &self,
        name: &str,
        purge_snapshots: bool,
        disk_size_override: Option<u64>,
    ) -> Result<WorkstationStatus> {
        validate_store_segment("workstation name", name)?;
        let layout = self.disk_layout(name)?;
        let _lock = layout
            .try_acquire_lock()
            .context("stop the running workstation (`alan workstation stop`) before resetting")?;
        let persisted = read_persisted_state(&layout.root)?;
        let vm_id = persisted
            .as_ref()
            .map_or_else(|| default_vm_id(name), |st| st.vm_id.clone());
        let disk_size = disk_size_override
            .or_else(|| persisted.as_ref().map(|st| st.disk_size_bytes))
            .unwrap_or(DEFAULT_DISK_SIZE_BYTES);

        let _ = self.substrate.delete(&vm_id).await;
        layout.reset_disk(disk_size, purge_snapshots)?;
        substrate::invalidate_apple_container_generation(&layout.root);

        let updated = PersistedWorkstationState {
            name: name.to_string(),
            disk_size_bytes: disk_size,
            cpus: persisted.as_ref().map_or(DEFAULT_VM_CPUS, |st| st.cpus),
            memory_mib: persisted
                .as_ref()
                .map_or(DEFAULT_VM_MEMORY_MIB, |st| st.memory_mib),
            network_enabled: persisted.as_ref().is_some_and(|st| st.network_enabled),
            vm_id,
            backend: self.substrate.probe().backend,
            boot_id: None,
            host_pid: None,
            endpoint_dir: None,
            host_projection_root: persisted
                .as_ref()
                .and_then(|st| st.host_projection_root.clone()),
            host_projection_mount: persisted
                .as_ref()
                .and_then(|st| st.host_projection_mount.clone()),
            last_snapshot: if purge_snapshots {
                None
            } else {
                persisted.and_then(|st| st.last_snapshot)
            },
            updated_at_ms: disk::now_ms(),
        };
        write_persisted_state(&layout.root, &updated)?;
        self.status(name)
    }
}

/// Active handle owning a booted Local Persistent VM Workstation, its real [`crate::AlanOsHost`]
/// `aP` attachment endpoint, its optional Host-side Secret Guard read-only projection, and its lock.
pub struct RunningWorkstationVm {
    manager: WorkstationVmManager,
    config: WorkstationBootConfig,
    layout: WorkstationDiskLayout,
    handle: Option<VmInstanceHandle>,
    projection: Option<GuardedHostProjection>,
    ap_endpoint: Option<WorkstationApEndpoint>,
    _lock: WorkstationLock,
}

impl RunningWorkstationVm {
    /// Name of this running Workstation.
    pub fn name(&self) -> &str {
        &self.config.name
    }

    /// Managed disk layout strictly inside `System Store/workstations/<name>/`.
    pub fn disk_layout(&self) -> &WorkstationDiskLayout {
        &self.layout
    }

    /// Live `HostEndpointPaths` exposing the unified `Workstation Host` `aP` attachment surface.
    pub fn endpoint_paths(&self) -> Result<&HostEndpointPaths> {
        self.ap_endpoint
            .as_ref()
            .map(WorkstationApEndpoint::paths)
            .context("workstation aP endpoint is stopped")
    }

    /// Private VM-side `aP`/`vsock` socket carrying the guarded read-only host projection, if enabled.
    pub fn projection_socket(&self) -> Option<&Path> {
        self.projection
            .as_ref()
            .map(GuardedHostProjection::socket_path)
    }

    #[cfg(test)]
    pub(crate) fn root_pid(&self) -> Option<alan_kernel::Pid> {
        self.ap_endpoint
            .as_ref()
            .map(WorkstationApEndpoint::root_pid)
    }

    #[cfg(test)]
    pub(crate) fn host_mount_service(&self) -> Option<Arc<alan_service_manager::HostMountService>> {
        self.ap_endpoint
            .as_ref()
            .map(WorkstationApEndpoint::host_mount_service)
    }

    /// Live status snapshot for this running Workstation.
    pub fn status(&self) -> Result<WorkstationStatus> {
        self.manager.status(&self.config.name)
    }

    /// Attach to this running VM Workstation via [`LocalAttachment`] (identical to Host-Native).
    pub async fn attach(&self) -> Result<AttachedNamespace> {
        let paths = self.endpoint_paths()?.clone();
        LocalAttachment::new(paths).connect().await
    }

    /// Execute a command inside the running VM's private persistent space.
    pub async fn exec_in_vm(&self, command: &str) -> Result<VmExecOutput> {
        let handle = self
            .handle
            .as_ref()
            .context("workstation VM is not running")?;
        self.manager.substrate.exec(handle, command).await
    }

    /// Drain `/mnt/personal` `aP` writes and VM `bash` tool execution, flush and suspend the
    /// guest VM for the entire clone window, take an atomic CoW snapshot of `disk/`, and always
    /// resume the guest afterward (including on snapshot errors).
    pub async fn snapshot(
        &self,
        snapshot_id: &str,
        note: Option<String>,
    ) -> Result<WorkstationSnapshotRecord> {
        validate_store_segment("snapshot id", snapshot_id)?;
        let handle = self
            .handle
            .as_ref()
            .context("workstation VM is not running")?;
        let ap_endpoint = self
            .ap_endpoint
            .as_ref()
            .context("workstation aP endpoint is not running")?;
        // Drain all active `/mnt/personal` aP writes and VM tool commands while cloning.
        let _personal_quiesce_guard = ap_endpoint.quiesce_personal().await;
        // Flush and suspend guest execution so background writers cannot mutate `disk/` mid-clone.
        self.manager.substrate.suspend_for_snapshot(handle).await?;
        let snapshot_res = self
            .layout
            .create_snapshot(snapshot_id, note)
            .and_then(|record| {
                update_last_snapshot(&self.layout.root, Some(record.id.clone()))?;
                Ok(record)
            });
        // Always resume the suspended guest before releasing the quiesce guard, even on errors.
        let resume_res = self.manager.substrate.resume_after_snapshot(handle).await;
        match (snapshot_res, resume_res) {
            (Ok(record), Ok(())) => Ok(record),
            (Err(snap_err), Ok(())) => Err(snap_err),
            (Ok(_), Err(resume_err)) => {
                Err(resume_err.context("snapshot created, but resuming suspended VM failed"))
            }
            (Err(snap_err), Err(resume_err)) => Err(snap_err.context(format!(
                "additionally failed to resume suspended VM after snapshot error: {resume_err}"
            ))),
        }
    }

    /// Cleanly stop the VM, atomically roll back the private disk to `snapshot_id`, and reboot
    /// the VM + unified `AlanOsHost` `aP` surface onto the restored snapshot state.
    pub async fn rollback(&mut self, snapshot_id: &str) -> Result<WorkstationStatus> {
        validate_store_segment("snapshot id", snapshot_id)?;
        let vm_id = self
            .handle
            .as_ref()
            .map_or_else(|| default_vm_id(&self.config.name), |h| h.vm_id.clone());
        // Online rollback is about to discard the live container and restore `snapshot_id`,
        // so tolerate a failed capture of the about-to-be-discarded live container.
        let _ = self.teardown_live_layers().await;
        let _ = self.manager.substrate.delete(&vm_id).await;
        clear_live_state(&self.layout.root)?;
        self.layout.rollback_to_snapshot(snapshot_id)?;
        substrate::invalidate_apple_container_generation(&self.layout.root);
        update_last_snapshot(&self.layout.root, Some(snapshot_id.to_string()))?;

        let (handle, projection, ap_endpoint) =
            Box::pin(self.manager.start_live_layers(&self.config, &self.layout)).await?;
        self.handle = Some(handle);
        self.projection = projection;
        self.ap_endpoint = Some(ap_endpoint);
        self.status()
    }

    /// Gracefully stop the VM, revoke any Host projection, tear down the `AlanOsHost` endpoint,
    /// mark the Workstation stopped, and release the exclusive lock.
    pub async fn stop(mut self) -> Result<WorkstationStatus> {
        self.teardown_live_layers().await?;
        clear_live_state(&self.layout.root)?;
        let name = self.config.name.clone();
        let manager = self.manager.clone();
        drop(self);
        manager.status(&name)
    }

    async fn teardown_live_layers(&mut self) -> Result<()> {
        if let Some(ap) = self.ap_endpoint.take() {
            ap.stop().await;
        }
        if let Some(proj) = self.projection.take() {
            proj.revoke_and_stop().await;
        }
        if let Some(handle) = self.handle.take() {
            self.manager.substrate.stop(&handle).await?;
        }
        Ok(())
    }
}

impl Drop for RunningWorkstationVm {
    fn drop(&mut self) {
        // Ensure dropping a live handle without calling `.stop().await` never leaks the VM,
        // projection, aP socket, or stale running state in `state.json`.
        drop(self.ap_endpoint.take());
        drop(self.projection.take());
        if let Some(handle) = self.handle.take() {
            self.manager.substrate.stop_sync_on_drop(&handle);
        }
        let _ = clear_live_state(&self.layout.root);
    }
}

fn default_vm_id(name: &str) -> String {
    format!("alan-ws-{name}")
}

fn resolve_runtime_endpoint_dir(name: &str, explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(dir) = explicit {
        return Ok(dir.to_path_buf());
    }
    // Keep Unix socket path compact and collision-free well under macOS's 104-byte sun_path limit.
    let uid = crate::local::endpoint::current_uid();
    let tag = if name.len() <= 16 {
        name.to_string()
    } else {
        let prefix: String = name.chars().take(10).collect();
        let hash = fnv1a_32(name.as_bytes());
        format!("{prefix}-{hash:08x}")
    };
    let base = std::env::temp_dir().join(format!("alan-vm-{uid}-{tag}"));
    if HostEndpointPaths::from_endpoint_dir(&base).is_ok() {
        Ok(base)
    } else {
        Ok(PathBuf::from("/tmp").join(format!("alan-vm-{uid}-{tag}")))
    }
}

fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &b in bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

fn clear_live_state(workstation_root: &Path) -> Result<()> {
    if let Some(mut persisted) = read_persisted_state(workstation_root)? {
        persisted.boot_id = None;
        persisted.host_pid = None;
        persisted.endpoint_dir = None;
        persisted.updated_at_ms = disk::now_ms();
        write_persisted_state(workstation_root, &persisted)?;
    }
    Ok(())
}

fn read_persisted_state(workstation_root: &Path) -> Result<Option<PersistedWorkstationState>> {
    let path = workstation_root.join(STATE_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let raw =
        fs::read(&path).with_context(|| format!("read workstation state {}", path.display()))?;
    let state: PersistedWorkstationState = serde_json::from_slice(&raw)
        .with_context(|| format!("parse workstation state {}", path.display()))?;
    Ok(Some(state))
}

fn write_persisted_state(workstation_root: &Path, state: &PersistedWorkstationState) -> Result<()> {
    disk::ensure_private_dir(workstation_root)?;
    disk::write_json_atomic(
        &workstation_root.join(STATE_FILE),
        state,
        "workstation state",
    )
}

fn update_last_snapshot(workstation_root: &Path, snapshot_id: Option<String>) -> Result<()> {
    if let Some(mut state) = read_persisted_state(workstation_root)? {
        state.last_snapshot = snapshot_id;
        state.updated_at_ms = disk::now_ms();
        write_persisted_state(workstation_root, &state)?;
    }
    Ok(())
}
