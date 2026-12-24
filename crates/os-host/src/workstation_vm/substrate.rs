//! Generalized persistent VM substrate reusing ADR-0067's `apple/container` (macOS
//! Apple Silicon) and `libkrun` / Linux KVM virtualization backends.
//!
//! Fails closed when no qualified hypervisor backend, daemon, or guest runtime is
//! available — never silently downgrades a Local VM Workstation to unsandboxed Host
//! execution and never reports a VM started before confirming live guest readiness.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use super::host_projection::ProjectionBridgeMode;
pub use super::substrate_apple::AppleContainerSubstrate;
pub(crate) use super::substrate_apple::{
    ensure_offline_snapshot_rootfs_fresh, invalidate_apple_container_generation,
};
pub use super::substrate_linux::LibkrunKvmSubstrate;

/// Virtualization backend kind driving a Local Persistent VM Workstation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmBackendKind {
    /// macOS Apple Silicon `apple/container` (`Virtualization.framework` + VirtioFS + vsock).
    AppleContainer,
    /// Linux KVM `libkrun` rootless microVM (`AF_VSOCK` + VirtioFS + sparse block disk).
    LibkrunKvm,
    /// Deterministic local test substrate operating strictly inside the managed VM private disk.
    #[cfg(any(test, feature = "test-utils"))]
    Simulated,
    /// No qualified local VM substrate is present on this machine.
    Unavailable,
}

impl VmBackendKind {
    /// Stable lowercase identifier for CLI and JSON output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AppleContainer => "apple_container",
            Self::LibkrunKvm => "libkrun_kvm",
            #[cfg(any(test, feature = "test-utils"))]
            Self::Simulated => "simulated",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Truthful availability probe for a Local VM Workstation substrate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmBackendProbe {
    pub backend: VmBackendKind,
    pub available: bool,
    pub detail: String,
}

/// Launch specification passed from `WorkstationVmManager` to a [`VmSubstrate`].
#[derive(Clone, Debug)]
pub struct VmLaunchSpec {
    pub workstation_name: String,
    /// Managed Workstation root directory (`System Store/workstations/<name>/`, outside `disk/`).
    pub workstation_root: PathBuf,
    pub vm_id: String,
    pub runtime_dir: PathBuf,
    pub disk_image_path: PathBuf,
    /// Persistent personal directory (`disk/data/personal/`), mounted 1:1 at `/personal` in guest
    /// and `/mnt/personal` over `aP`.
    pub personal_dir: PathBuf,
    /// Persistent tool cache directory (`disk/data/cache/`).
    pub cache_dir: PathBuf,
    /// Persistent browser profile directory (`disk/data/browser-profile/`).
    pub browser_profile_dir: PathBuf,
    /// Persistent guest rootfs directory (`disk/data/rootfs/`), backing Linux `krun_set_root`
    /// and macOS `apple/container` rootfs overlay snapshots/restores inside `disk/`.
    pub rootfs_dir: PathBuf,
    pub projection_ap_socket: Option<PathBuf>,
    pub projection_mount_point: Option<String>,
    pub cpus: u8,
    pub memory_mib: u32,
    pub network_enabled: bool,
}

/// Live VM instance handle returned by [`VmSubstrate::start`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmInstanceHandle {
    pub backend: VmBackendKind,
    pub vm_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub detail: String,
}

/// Result of executing a command inside a running persistent VM Workstation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmExecOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Persistent VM backend contract generalizing ADR-0067's microVM substrates.
#[async_trait]
pub trait VmSubstrate: Send + Sync {
    /// Probe whether the substrate, daemon, and guest image/rootfs are qualified and available.
    fn probe(&self) -> VmBackendProbe;

    /// Socket direction expected by this substrate for the optional Host Secret Guard projection.
    fn projection_bridge_mode(&self) -> ProjectionBridgeMode {
        ProjectionBridgeMode::HostListen
    }

    /// Boot or resume the persistent VM attached to the dual-volume paths in `spec` and confirm
    /// live guest readiness before returning.
    async fn start(&self, spec: &VmLaunchSpec) -> Result<VmInstanceHandle>;

    /// Execute a command inside the running VM's private persistent space.
    async fn exec(&self, handle: &VmInstanceHandle, command: &str) -> Result<VmExecOutput>;

    /// Execute a command inside the running VM with an optional bounded timeout.
    ///
    /// Substrates with persistent stdio framing (`LibkrunKvmSubstrate`, `AppleContainerSubstrate`)
    /// override this so timeouts terminate the guest workload cleanly and cancellation restores
    /// framing before any subsequent execution.
    async fn exec_with_timeout(
        &self,
        handle: &VmInstanceHandle,
        command: &str,
        timeout: Option<Duration>,
    ) -> Result<VmExecOutput> {
        match timeout {
            Some(dur) => tokio::time::timeout(dur, self.exec(handle, command))
                .await
                .map_err(|_| {
                    anyhow::anyhow!(
                        "Local VM Workstation command timed out after {}s in `{}`",
                        dur.as_secs(),
                        handle.vm_id
                    )
                })?,
            None => self.exec(handle, command).await,
        }
    }

    /// Flush guest buffers and suspend all guest execution/mutations for the duration of an
    /// online snapshot clone so background guest writers cannot mutate `disk/` mid-clone.
    async fn suspend_for_snapshot(&self, handle: &VmInstanceHandle) -> Result<()>;

    /// Resume a guest previously suspended by [`VmSubstrate::suspend_for_snapshot`], restoring
    /// normal execution (must always be invoked after snapshot clone, including on clone errors).
    async fn resume_after_snapshot(&self, handle: &VmInstanceHandle) -> Result<()>;

    /// Gracefully stop the running persistent VM while keeping its private disk intact.
    async fn stop(&self, handle: &VmInstanceHandle) -> Result<()>;

    /// Best-effort synchronous stop invoked by [`super::RunningWorkstationVm`]'s `Drop` guard
    /// if dropped without awaiting `.stop()`.
    fn stop_sync_on_drop(&self, handle: &VmInstanceHandle);

    /// Remove any hypervisor container/VM registration for `vm_id` during reset or rollback.
    async fn delete(&self, vm_id: &str) -> Result<()>;
}

/// Select the canonical platform VM substrate for the current host OS and architecture.
pub fn detect_platform_substrate() -> Arc<dyn VmSubstrate> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        Arc::new(AppleContainerSubstrate::new())
    }
    #[cfg(target_os = "linux")]
    {
        Arc::new(LibkrunKvmSubstrate::new())
    }
    #[cfg(not(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64"))))]
    {
        Arc::new(UnavailableVmSubstrate::new(
            "Local VM Workstation requires Apple Silicon macOS (apple/container) or Linux KVM (libkrun)",
        ))
    }
}

/// Fail-closed substrate returned on unsupported platforms.
#[derive(Clone, Debug)]
pub struct UnavailableVmSubstrate {
    reason: String,
}

impl UnavailableVmSubstrate {
    /// Construct an unavailable substrate reporting `reason`.
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

#[async_trait]
impl VmSubstrate for UnavailableVmSubstrate {
    fn probe(&self) -> VmBackendProbe {
        VmBackendProbe {
            backend: VmBackendKind::Unavailable,
            available: false,
            detail: self.reason.clone(),
        }
    }

    async fn start(&self, _spec: &VmLaunchSpec) -> Result<VmInstanceHandle> {
        bail!("{}", self.reason)
    }

    async fn exec(&self, _handle: &VmInstanceHandle, _command: &str) -> Result<VmExecOutput> {
        bail!("{}", self.reason)
    }

    async fn suspend_for_snapshot(&self, _handle: &VmInstanceHandle) -> Result<()> {
        bail!("{}", self.reason)
    }

    async fn resume_after_snapshot(&self, _handle: &VmInstanceHandle) -> Result<()> {
        bail!("{}", self.reason)
    }

    async fn stop(&self, _handle: &VmInstanceHandle) -> Result<()> {
        Ok(())
    }

    fn stop_sync_on_drop(&self, _handle: &VmInstanceHandle) {}

    async fn delete(&self, _vm_id: &str) -> Result<()> {
        Ok(())
    }
}
