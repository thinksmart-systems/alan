//! Generalized persistent VM substrate reusing ADR-0067's `apple/container` (macOS
//! Apple Silicon) and `libkrun` / Linux KVM virtualization backends.
//!
//! Fails closed when no qualified hypervisor backend, daemon, or guest runtime is
//! available — never silently downgrades a Local VM Workstation to unsandboxed Host
//! execution and never reports a VM started before confirming live guest readiness.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use uuid::Uuid;

use super::host_projection::ProjectionBridgeMode;
pub use super::substrate_linux::LibkrunKvmSubstrate;

#[cfg(target_os = "macos")]
const APPLE_CONTAINER_CODESIGN_REQ: &str = r#"-R=anchor apple generic and identifier "com.apple.container.cli" and certificate leaf[subject.OU] = "UPBK2H6LZM""#;
#[cfg(target_os = "macos")]
const DEFAULT_WORKSTATION_IMAGE: &str = "docker.io/library/rust@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900";

const APPLE_INSTANCE_META_FILE: &str = ".alan-apple-instance.json";
const APPLE_ACTIVE_GEN_FILE: &str = ".alan-apple-gen";
const APPLE_ROOTFS_OVERLAY_ARCHIVE: &str = "rootfs-overlay.tar";

const APPLE_CAPTURE_OVERLAY_SH: &str = r#"set -e
paths=""
for p in /etc /opt /root /usr/local /var/lib/dpkg /var/lib/apt /var/cache/apt; do
    [ -e "$p" ] && paths="$paths $p"
done
if [ -n "$paths" ]; then
    tar -cpf /var/lib/alan-rootfs/rootfs-overlay.tar.tmp $paths
    mv /var/lib/alan-rootfs/rootfs-overlay.tar.tmp /var/lib/alan-rootfs/rootfs-overlay.tar
fi
sync
"#;

const APPLE_RESTORE_OVERLAY_SH: &str = r#"set -e
if [ -f /var/lib/alan-rootfs/rootfs-overlay.tar ]; then
    tar -xpf /var/lib/alan-rootfs/rootfs-overlay.tar -C /
    sync
fi
"#;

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
    /// Substrates with persistent stdio framing (`LibkrunKvmSubstrate`) override this so
    /// timeouts terminate the guest workload cleanly and cancellation restores framing before
    /// any subsequent execution.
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

/// Invalidate the recorded active Apple container generation outside `disk/` so the next boot
/// after an offline or online rollback recreates the container and restores the snapshotted
/// `disk/data/rootfs/rootfs-overlay.tar` cleanly.
pub(crate) fn invalidate_apple_container_generation(workstation_root: &Path) {
    let _ = std::fs::remove_file(workstation_root.join(APPLE_ACTIVE_GEN_FILE));
}

/// Fingerprint of container creation parameters that require recreating an Apple container.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AppleContainerFingerprint {
    pub image: String,
    pub cpus: u8,
    pub memory_mib: u32,
    pub network_enabled: bool,
    pub projection_ap_socket: Option<PathBuf>,
    pub projection_mount_point: Option<String>,
    pub personal_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub browser_profile_dir: PathBuf,
    pub rootfs_dir: PathBuf,
    pub disk_image_path: PathBuf,
}

impl AppleContainerFingerprint {
    pub(crate) fn from_spec(spec: &VmLaunchSpec, image: &str) -> Self {
        Self {
            image: image.to_string(),
            cpus: spec.cpus,
            memory_mib: spec.memory_mib,
            network_enabled: spec.network_enabled,
            projection_ap_socket: spec.projection_ap_socket.clone(),
            projection_mount_point: spec.projection_mount_point.clone(),
            personal_dir: spec.personal_dir.clone(),
            cache_dir: spec.cache_dir.clone(),
            browser_profile_dir: spec.browser_profile_dir.clone(),
            rootfs_dir: spec.rootfs_dir.clone(),
            disk_image_path: spec.disk_image_path.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AppleInstanceMeta {
    pub generation: Uuid,
    pub fingerprint: AppleContainerFingerprint,
}

/// Decision for how `AppleContainerSubstrate::start` handles an existing or absent container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppleStartPlan {
    /// Container exists, active generation matches `disk/`, and launch spec is unchanged:
    /// simply `container start` to preserve 100% of installed packages and guest rootfs state.
    ReuseExisting,
    /// Container must be recreated (rollback, missing container, or spec change) and a persisted
    /// `disk/data/rootfs/rootfs-overlay.tar` archive is present to restore into the new container.
    RecreateAndRestoreOverlay {
        capture_existing_before_delete: bool,
    },
    /// Container must be created fresh with no rootfs overlay to restore (initial boot or reset).
    RecreateFresh,
}

pub(crate) fn apple_container_start_plan(
    workstation_root: &Path,
    rootfs_dir: &Path,
    current_fingerprint: &AppleContainerFingerprint,
    container_exists: bool,
) -> AppleStartPlan {
    let instance_meta: Option<AppleInstanceMeta> =
        std::fs::read_to_string(rootfs_dir.join(APPLE_INSTANCE_META_FILE))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok());
    let active_gen: Option<Uuid> =
        std::fs::read_to_string(workstation_root.join(APPLE_ACTIVE_GEN_FILE))
            .ok()
            .and_then(|raw| Uuid::parse_str(raw.trim()).ok());
    let has_overlay = rootfs_dir.join(APPLE_ROOTFS_OVERLAY_ARCHIVE).is_file();

    if let (Some(meta), Some(live_gen)) = (&instance_meta, active_gen)
        && container_exists
        && meta.generation == live_gen
    {
        if &meta.fingerprint == current_fingerprint {
            return AppleStartPlan::ReuseExisting;
        }
        // Launch spec changed on the same live generation: capture live rootfs before deleting
        // so installed packages survive CPU/memory/network/projection reconfiguration.
        return AppleStartPlan::RecreateAndRestoreOverlay {
            capture_existing_before_delete: true,
        };
    }

    if has_overlay {
        AppleStartPlan::RecreateAndRestoreOverlay {
            capture_existing_before_delete: false,
        }
    } else {
        AppleStartPlan::RecreateFresh
    }
}

fn record_apple_instance_meta(
    workstation_root: &Path,
    rootfs_dir: &Path,
    generation: Uuid,
    fingerprint: &AppleContainerFingerprint,
) -> Result<()> {
    let meta = AppleInstanceMeta {
        generation,
        fingerprint: fingerprint.clone(),
    };
    std::fs::write(
        rootfs_dir.join(APPLE_INSTANCE_META_FILE),
        serde_json::to_vec_pretty(&meta)?,
    )?;
    std::fs::write(
        workstation_root.join(APPLE_ACTIVE_GEN_FILE),
        format!("{generation}\n"),
    )?;
    Ok(())
}

/// macOS Apple Silicon `apple/container` persistent Workstation VM backend (ADR-0067 / ADR-0073).
#[derive(Clone, Debug, Default)]
pub struct AppleContainerSubstrate {
    image_override: Option<String>,
    live_projections: Arc<Mutex<HashMap<String, Option<String>>>>,
}

impl AppleContainerSubstrate {
    /// Construct an Apple Silicon `apple/container` persistent Workstation substrate.
    pub fn new() -> Self {
        Self::default()
    }

    /// Override the pinned guest OCI image reference used for the Workstation VM.
    pub fn with_image(mut self, image: impl Into<String>) -> Self {
        self.image_override = Some(image.into());
        self
    }

    fn selected_image(&self) -> &str {
        self.image_override.as_deref().unwrap_or({
            #[cfg(target_os = "macos")]
            {
                DEFAULT_WORKSTATION_IMAGE
            }
            #[cfg(not(target_os = "macos"))]
            {
                "unavailable"
            }
        })
    }

    #[cfg(target_os = "macos")]
    fn resolve_verified_cli() -> Result<PathBuf> {
        let cli = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|path| path.is_absolute())
            .map(|path| path.join("container"))
            .find(|path| path.is_file())
            .context(
                "Local VM Workstation on macOS requires Apple `container` CLI on PATH (install Apple Container on Apple Silicon macOS 26+)",
            )?;
        let cli = std::fs::canonicalize(cli)?;
        let verified = std::process::Command::new("/usr/bin/codesign")
            .env_clear()
            .current_dir("/")
            .args(["--verify", APPLE_CONTAINER_CODESIGN_REQ])
            .arg(&cli)
            .output()
            .context("verify Apple container CLI signature")?;
        ensure!(
            verified.status.success(),
            "Apple `container` CLI signature verification failed"
        );
        Ok(cli)
    }

    #[cfg(not(target_os = "macos"))]
    fn resolve_verified_cli() -> Result<PathBuf> {
        bail!("AppleContainerSubstrate is only supported on Apple Silicon macOS")
    }

    #[cfg(target_os = "macos")]
    fn verify_runtime_and_image(&self, cli: &Path) -> Result<()> {
        let daemon = std::process::Command::new(cli)
            .env_clear()
            .current_dir("/")
            .args(["ls"])
            .output()
            .context("probe Apple container runtime daemon")?;
        ensure!(
            daemon.status.success(),
            "Apple `container` service is not running (run `container system start`)"
        );
        let image = self.selected_image();
        let inspect = std::process::Command::new(cli)
            .env_clear()
            .current_dir("/")
            .args(["image", "inspect", image])
            .output()
            .context("inspect cached Apple container guest image")?;
        ensure!(
            inspect.status.success(),
            "Local VM Workstation requires cached Apple container image {image}"
        );
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    fn verify_runtime_and_image(&self, _cli: &Path) -> Result<()> {
        bail!("AppleContainerSubstrate is only supported on Apple Silicon macOS")
    }

    async fn wait_for_guest_readiness(
        &self,
        handle: &VmInstanceHandle,
        projection_mount_point: Option<&str>,
    ) -> Result<()> {
        let readiness_cmd = match projection_mount_point {
            Some(mount_point) => format!("test -d /personal && test -d '{mount_point}'"),
            None => "test -d /personal".to_string(),
        };
        for _ in 0..20 {
            if matches!(self.exec(handle, &readiness_cmd).await, Ok(ref out) if out.exit_code == 0)
            {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        bail!("Apple container VM started but failed guest readiness verification")
    }

    async fn capture_rootfs_overlay(&self, handle: &VmInstanceHandle) -> Result<()> {
        let out = self.exec(handle, APPLE_CAPTURE_OVERLAY_SH).await?;
        ensure!(
            out.exit_code == 0,
            "Apple container guest rootfs snapshot archive failed (exit={}, stderr={})",
            out.exit_code,
            out.stderr.trim()
        );
        Ok(())
    }

    async fn restore_rootfs_overlay(&self, handle: &VmInstanceHandle) -> Result<()> {
        let out = self.exec(handle, APPLE_RESTORE_OVERLAY_SH).await?;
        ensure!(
            out.exit_code == 0,
            "Apple container guest rootfs restore failed (exit={}, stderr={})",
            out.exit_code,
            out.stderr.trim()
        );
        Ok(())
    }

    async fn stop_container_only(&self, cli: &Path, vm_id: &str) -> Result<()> {
        let output = Command::new(cli)
            .env_clear()
            .current_dir("/")
            .args(["stop", vm_id])
            .output()
            .await
            .context("stop Apple container Workstation VM")?;
        ensure!(
            output.status.success(),
            "Apple container VM stop failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(())
    }
}

#[async_trait]
impl VmSubstrate for AppleContainerSubstrate {
    fn probe(&self) -> VmBackendProbe {
        match Self::resolve_verified_cli().and_then(|cli| {
            self.verify_runtime_and_image(&cli)?;
            Ok(cli)
        }) {
            Ok(cli) => VmBackendProbe {
                backend: VmBackendKind::AppleContainer,
                available: true,
                detail: format!(
                    "verified Apple container CLI at {} with cached guest image",
                    cli.display()
                ),
            },
            Err(err) => VmBackendProbe {
                backend: VmBackendKind::AppleContainer,
                available: false,
                detail: err.to_string(),
            },
        }
    }

    fn projection_bridge_mode(&self) -> ProjectionBridgeMode {
        // `apple/container --publish-socket <host>:<guest>` binds the host proxy socket
        // forwarding to the guest listener (`/run/alan/ap.sock`), so Host connects out.
        ProjectionBridgeMode::HostConnect
    }

    async fn start(&self, spec: &VmLaunchSpec) -> Result<VmInstanceHandle> {
        use std::os::unix::fs::PermissionsExt;

        let cli = Self::resolve_verified_cli()?;
        self.verify_runtime_and_image(&cli)?;

        let personal_dir = spec
            .personal_dir
            .to_str()
            .context("invalid workstation personal directory path")?;
        let cache_dir = spec
            .cache_dir
            .to_str()
            .context("invalid workstation cache directory path")?;
        let browser_dir = spec
            .browser_profile_dir
            .to_str()
            .context("invalid workstation browser profile directory path")?;
        let rootfs_dir = spec
            .rootfs_dir
            .to_str()
            .context("invalid workstation rootfs directory path")?;
        let image_dir = spec
            .disk_image_path
            .parent()
            .and_then(Path::to_str)
            .context("invalid workstation disk image directory")?;
        ensure!(
            [personal_dir, cache_dir, browser_dir, rootfs_dir, image_dir]
                .iter()
                .all(|p| !p.contains([':', ','])),
            "unsupported colon or comma in workstation volume path"
        );

        let image = self.selected_image();
        let apple = || {
            let mut cmd = Command::new(&cli);
            cmd.env_clear()
                .current_dir("/")
                .kill_on_drop(true)
                .stdin(Stdio::null());
            cmd
        };

        let container_exists = apple()
            .args(["inspect", &spec.vm_id])
            .output()
            .await
            .is_ok_and(|out| out.status.success());
        let fingerprint = AppleContainerFingerprint::from_spec(spec, image);
        let plan = apple_container_start_plan(
            &spec.workstation_root,
            &spec.rootfs_dir,
            &fingerprint,
            container_exists,
        );

        let handle = VmInstanceHandle {
            backend: VmBackendKind::AppleContainer,
            vm_id: spec.vm_id.clone(),
            pid: None,
            detail: format!("apple/container persistent VM `{}`", spec.vm_id),
        };
        let proj_mount = spec
            .projection_ap_socket
            .as_ref()
            .and(spec.projection_mount_point.clone());

        if let Some(ap_sock) = &spec.projection_ap_socket {
            let helper_bytes = crate::cow_workspaces::embedded_guest_mount_helper();
            ensure!(
                !helper_bytes.is_empty(),
                "Local VM Workstation host projection on Apple container requires a Host built with ALAN_GUEST_MOUNT"
            );
            let helper_dir = spec.runtime_dir.join("guest-bin");
            std::fs::create_dir_all(&helper_dir)?;
            std::fs::set_permissions(&helper_dir, std::fs::Permissions::from_mode(0o700))?;
            let helper_bin = helper_dir.join("mount");
            super::substrate_linux::write_executable_atomic(&helper_bin, helper_bytes)?;
            let _ = ap_sock;
        }

        if plan == AppleStartPlan::ReuseExisting {
            let started = apple()
                .args(["start", &spec.vm_id])
                .output()
                .await
                .context("start existing Apple container Workstation VM")?;
            ensure!(
                started.status.success(),
                "Apple container VM start failed: {}",
                String::from_utf8_lossy(&started.stderr).trim()
            );
            self.wait_for_guest_readiness(&handle, proj_mount.as_deref())
                .await?;
            self.live_projections
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(spec.vm_id.clone(), proj_mount);
            return Ok(handle);
        }

        // Preserve live rootfs overlay before deleting a container whose launch flags changed.
        if let AppleStartPlan::RecreateAndRestoreOverlay {
            capture_existing_before_delete: true,
        } = plan
            && apple()
                .args(["start", &spec.vm_id])
                .output()
                .await
                .is_ok_and(|o| o.status.success())
        {
            let _ = self.capture_rootfs_overlay(&handle).await;
            let _ = self.stop_container_only(&cli, &spec.vm_id).await;
        }

        if container_exists {
            let _ = apple()
                .args(["delete", "--force", &spec.vm_id])
                .output()
                .await;
        }

        let mut create = apple();
        create
            .args(["create", "--name", &spec.vm_id])
            .args(["--cpus", &spec.cpus.to_string()])
            .args(["--memory", &format!("{}M", spec.memory_mib)])
            .args(["--volume", &format!("{personal_dir}:/personal")])
            .args(["--volume", &format!("{cache_dir}:/var/lib/alan-cache")])
            .args([
                "--volume",
                &format!("{browser_dir}:/var/lib/alan-browser-profile"),
            ])
            .args(["--volume", &format!("{rootfs_dir}:/var/lib/alan-rootfs")])
            .args(["--volume", &format!("{image_dir}:/var/lib/alan-disk")])
            .args(["--workdir", "/personal"]);
        if !spec.network_enabled {
            create.args(["--network", "none", "--no-dns"]);
        }

        if let Some(ap_sock) = &spec.projection_ap_socket {
            let helper_dir = spec.runtime_dir.join("guest-bin");
            // `alan-guest-mount` mounts Guest FUSE then immediately drops ALL capabilities
            // and sets NoNewPrivs before execing the idle workstation loop (ADR-0067).
            create
                .args(["--cap-add", "CAP_SYS_ADMIN", "--mount"])
                .arg(format!(
                    "type=bind,source={},target=/opt/alan,readonly",
                    helper_dir.display()
                ))
                .arg("--publish-socket")
                .arg(format!("{}:/run/alan/ap.sock", ap_sock.display()))
                .args([
                    "--entrypoint",
                    "/opt/alan/mount",
                    image,
                    "while true; do sleep 3600; done",
                ]);
        } else {
            create.args([
                "--cap-drop",
                "ALL",
                "--entrypoint",
                "/bin/sh",
                image,
                "-c",
                "while true; do sleep 3600; done",
            ]);
        }

        let created = create
            .output()
            .await
            .context("create Apple container Workstation VM")?;
        ensure!(
            created.status.success(),
            "Apple container VM creation failed: {}",
            String::from_utf8_lossy(&created.stderr).trim()
        );

        let started = apple()
            .args(["start", &spec.vm_id])
            .output()
            .await
            .context("start Apple container Workstation VM")?;
        if !started.status.success() {
            let _ = apple()
                .args(["delete", "--force", &spec.vm_id])
                .output()
                .await;
            bail!(
                "Apple container VM start failed: {}",
                String::from_utf8_lossy(&started.stderr).trim()
            );
        }

        if let Err(err) = self
            .wait_for_guest_readiness(&handle, proj_mount.as_deref())
            .await
        {
            let _ = self.stop_container_only(&cli, &spec.vm_id).await;
            let _ = self.delete(&spec.vm_id).await;
            return Err(err);
        }

        if matches!(plan, AppleStartPlan::RecreateAndRestoreOverlay { .. })
            && let Err(err) = self.restore_rootfs_overlay(&handle).await
        {
            let _ = self.stop_container_only(&cli, &spec.vm_id).await;
            let _ = self.delete(&spec.vm_id).await;
            return Err(err);
        }

        record_apple_instance_meta(
            &spec.workstation_root,
            &spec.rootfs_dir,
            Uuid::new_v4(),
            &fingerprint,
        )?;
        self.live_projections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(spec.vm_id.clone(), proj_mount);
        Ok(handle)
    }

    async fn exec(&self, handle: &VmInstanceHandle, command: &str) -> Result<VmExecOutput> {
        let cli = Self::resolve_verified_cli()?;
        let output = Command::new(&cli)
            .env_clear()
            .current_dir("/")
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .args(["exec", &handle.vm_id, "/bin/sh", "-c", command])
            .output()
            .await
            .context("exec command inside Apple container Workstation VM")?;
        Ok(VmExecOutput {
            exit_code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    async fn suspend_for_snapshot(&self, handle: &VmInstanceHandle) -> Result<()> {
        let cli = Self::resolve_verified_cli()?;
        // Persist writable guest rootfs state into managed `disk/data/rootfs/rootfs-overlay.tar`
        // and flush buffers, then stop the microVM so zero background writers can mutate `disk/`
        // while APFS `clonefile(2)` clones the snapshot.
        self.capture_rootfs_overlay(handle).await?;
        self.stop_container_only(&cli, &handle.vm_id).await
    }

    async fn resume_after_snapshot(&self, handle: &VmInstanceHandle) -> Result<()> {
        let cli = Self::resolve_verified_cli()?;
        let started = Command::new(&cli)
            .env_clear()
            .current_dir("/")
            .args(["start", &handle.vm_id])
            .output()
            .await
            .context("resume Apple container Workstation VM after snapshot")?;
        ensure!(
            started.status.success(),
            "Apple container VM resume after snapshot failed: {}",
            String::from_utf8_lossy(&started.stderr).trim()
        );
        let proj_mount = self
            .live_projections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle.vm_id)
            .cloned()
            .flatten();
        self.wait_for_guest_readiness(handle, proj_mount.as_deref())
            .await
    }

    async fn stop(&self, handle: &VmInstanceHandle) -> Result<()> {
        let cli = Self::resolve_verified_cli()?;
        // Best-effort capture of writable guest rootfs into `disk/data/rootfs/rootfs-overlay.tar`
        // before stopping so offline snapshots/rollbacks and spec changes retain guest packages,
        // while keeping the container itself intact for fast reuse on the next ordinary boot.
        let _ = self.capture_rootfs_overlay(handle).await;
        self.stop_container_only(&cli, &handle.vm_id).await
    }

    fn stop_sync_on_drop(&self, handle: &VmInstanceHandle) {
        if let Ok(cli) = Self::resolve_verified_cli() {
            let _ = std::process::Command::new(cli)
                .env_clear()
                .current_dir("/")
                .args(["stop", &handle.vm_id])
                .output();
        }
    }

    async fn delete(&self, vm_id: &str) -> Result<()> {
        self.live_projections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(vm_id);
        let Ok(cli) = Self::resolve_verified_cli() else {
            return Ok(());
        };
        let _ = Command::new(&cli)
            .env_clear()
            .current_dir("/")
            .args(["delete", "--force", vm_id])
            .output()
            .await;
        Ok(())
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
