//! macOS Apple Silicon `apple/container` persistent Workstation VM substrate (ADR-0067 / ADR-0073).
//!
//! Preserves guest rootfs state across ordinary `stop`/`boot` by reusing the live container
//! instance, captures writable guest rootfs paths into Host-owned `disk/data/rootfs/rootfs-overlay.tar`
//! on snapshot/stop, and restores archived filesystem metadata during a controlled PID 1
//! initialization phase **before** permanently dropping all Linux capabilities and setting
//! `NoNewPrivs=1` so every subsequent guest workload executes capability-free.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use uuid::Uuid;

use super::apple_scripts::{APPLE_CAPTURE_OVERLAY_SH, build_apple_create_args};
use super::host_projection::ProjectionBridgeMode;
use super::substrate::{
    VmBackendKind, VmBackendProbe, VmExecOutput, VmInstanceHandle, VmLaunchSpec, VmSubstrate,
};
use super::substrate_linux::{FramedGuestChannel, write_executable_atomic};

#[cfg(target_os = "macos")]
const APPLE_CONTAINER_CODESIGN_REQ: &str = r#"-R=anchor apple generic and identifier "com.apple.container.cli" and certificate leaf[subject.OU] = "UPBK2H6LZM""#;
#[cfg(target_os = "macos")]
const DEFAULT_WORKSTATION_IMAGE: &str = "docker.io/library/rust@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900";

const APPLE_INSTANCE_META_FILE: &str = ".alan-apple-instance.json";
const APPLE_ACTIVE_GEN_FILE: &str = ".alan-apple-gen";
const APPLE_CAPTURE_FRESH_FILE: &str = ".alan-apple-rootfs-captured";
pub(crate) const APPLE_ROOTFS_OVERLAY_ARCHIVE: &str = "rootfs-overlay.tar";
pub(crate) const APPLE_RESTORE_PENDING_FILE: &str = ".restore-pending";
const APPLE_CAPTURE_TIMEOUT: Duration = Duration::from_secs(75);
/// Bump whenever container entrypoint or init-phase protocol changes so existing containers
/// capture their overlay and recreate cleanly under the new protocol.
const APPLE_INIT_PROTOCOL_VERSION: u32 = 4;

fn read_uuid_file(path: &Path) -> Option<Uuid> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| Uuid::parse_str(raw.trim()).ok())
}

/// Invalidate the recorded active Apple container generation and capture-freshness marker outside
/// `disk/` so the next boot after rollback/reset recreates the container cleanly.
pub(crate) fn invalidate_apple_container_generation(workstation_root: &Path) {
    let _ = std::fs::remove_file(workstation_root.join(APPLE_ACTIVE_GEN_FILE));
    let _ = std::fs::remove_file(workstation_root.join(APPLE_CAPTURE_FRESH_FILE));
}

pub(crate) fn invalidate_apple_rootfs_capture_freshness(workstation_root: &Path) {
    let _ = std::fs::remove_file(workstation_root.join(APPLE_CAPTURE_FRESH_FILE));
}

fn mark_apple_rootfs_captured(workstation_root: &Path) -> Result<()> {
    if let Some(gen_id) = read_uuid_file(&workstation_root.join(APPLE_ACTIVE_GEN_FILE)) {
        std::fs::write(
            workstation_root.join(APPLE_CAPTURE_FRESH_FILE),
            format!("{gen_id}\n"),
        )?;
    }
    Ok(())
}

/// Fail closed before taking an offline snapshot if an active Apple container generation exists
/// whose rootfs was not cleanly captured on shutdown (e.g., failed shutdown capture or crash).
pub(crate) fn ensure_offline_snapshot_rootfs_fresh(
    workstation_root: &Path,
    rootfs_dir: &Path,
) -> Result<()> {
    let Some(live_gen) = read_uuid_file(&workstation_root.join(APPLE_ACTIVE_GEN_FILE)) else {
        return Ok(());
    };
    let captured_gen = read_uuid_file(&workstation_root.join(APPLE_CAPTURE_FRESH_FILE));
    let archive_non_empty = std::fs::metadata(rootfs_dir.join(APPLE_ROOTFS_OVERLAY_ARCHIVE))
        .is_ok_and(|m| m.is_file() && m.len() > 0);
    ensure!(
        captured_gen == Some(live_gen) && archive_non_empty,
        "cannot take offline snapshot: Apple container rootfs archive is missing or stale (last shutdown did not complete a clean rootfs capture; boot and cleanly stop the workstation or take an online snapshot first)"
    );
    Ok(())
}

/// Fingerprint of container creation parameters that require recreating an Apple container.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AppleContainerFingerprint {
    #[serde(default)]
    pub init_protocol_version: u32,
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
            init_protocol_version: APPLE_INIT_PROTOCOL_VERSION,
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
    let active_gen = read_uuid_file(&workstation_root.join(APPLE_ACTIVE_GEN_FILE));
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

pub(crate) struct LiveAppleSession {
    cli: PathBuf,
    spec: VmLaunchSpec,
    channel: Option<FramedGuestChannel>,
}

struct LiveAppleEntry {
    cli: PathBuf,
    workstation_root: PathBuf,
    rootfs_dir: PathBuf,
    channel_pid: Arc<AtomicU32>,
    session: Arc<tokio::sync::Mutex<LiveAppleSession>>,
}

/// macOS Apple Silicon `apple/container` persistent Workstation VM backend (ADR-0067 / ADR-0073).
#[derive(Clone, Default)]
pub struct AppleContainerSubstrate {
    image_override: Option<String>,
    sessions: Arc<std::sync::Mutex<HashMap<String, LiveAppleEntry>>>,
}

impl std::fmt::Debug for AppleContainerSubstrate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppleContainerSubstrate")
            .field("image_override", &self.image_override)
            .finish()
    }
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

    fn apple_cmd(cli: &Path) -> Command {
        let mut cmd = Command::new(cli);
        cmd.env_clear()
            .current_dir("/")
            .kill_on_drop(true)
            .stdin(Stdio::null());
        cmd
    }

    async fn spawn_attached_channel(cli: &Path, vm_id: &str) -> Result<FramedGuestChannel> {
        let mut cmd = Command::new(cli);
        cmd.env_clear()
            .current_dir("/")
            .args(["start", "--attach", "--interactive", vm_id]);
        FramedGuestChannel::spawn(cmd).await
    }

    async fn capture_rootfs_overlay_to(cli: &Path, vm_id: &str, rootfs_dir: &Path) -> Result<()> {
        let staged = rootfs_dir.join(format!(
            ".{APPLE_ROOTFS_OVERLAY_ARCHIVE}.tmp-{}",
            Uuid::new_v4().simple()
        ));
        let staged_file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)
            .with_context(|| format!("create staged Apple rootfs overlay {}", staged.display()))?;
        let child = Command::new(cli)
            .env_clear()
            .current_dir("/")
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::from(staged_file))
            .stderr(Stdio::piped())
            .args(["exec", vm_id, "/bin/sh", "-c", APPLE_CAPTURE_OVERLAY_SH])
            .spawn();
        let output = match child {
            Ok(child) => {
                match tokio::time::timeout(APPLE_CAPTURE_TIMEOUT, child.wait_with_output()).await {
                    Ok(res) => res,
                    Err(_) => {
                        let _ = std::fs::remove_file(&staged);
                        bail!(
                            "Apple container guest rootfs snapshot archive timed out after {}s",
                            APPLE_CAPTURE_TIMEOUT.as_secs()
                        );
                    }
                }
            }
            Err(err) => Err(err),
        };
        match output {
            Ok(out) if out.status.success() => {
                if std::fs::metadata(&staged)?.len() == 0 {
                    let _ = std::fs::remove_file(&staged);
                    bail!("Apple container guest rootfs snapshot archive produced empty output");
                }
                let final_path = rootfs_dir.join(APPLE_ROOTFS_OVERLAY_ARCHIVE);
                std::fs::File::open(&staged)?.sync_all()?;
                std::fs::rename(&staged, &final_path).with_context(|| {
                    format!(
                        "atomically commit Apple rootfs overlay {}",
                        final_path.display()
                    )
                })?;
                Ok(())
            }
            Ok(out) => {
                let _ = std::fs::remove_file(&staged);
                bail!(
                    "Apple container guest rootfs snapshot archive failed (exit={:?}, stderr={})",
                    out.status.code(),
                    String::from_utf8_lossy(&out.stderr).trim()
                )
            }
            Err(err) => {
                let _ = std::fs::remove_file(&staged);
                Err(err).context("exec Apple container guest rootfs snapshot archive")
            }
        }
    }

    async fn stop_container_only(cli: &Path, vm_id: &str) -> Result<()> {
        let output = Self::apple_cmd(cli)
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

    async fn force_stop_container(cli: &Path, vm_id: &str) {
        if Self::stop_container_only(cli, vm_id).await.is_err() {
            let _ = Self::apple_cmd(cli).args(["kill", vm_id]).output().await;
        }
    }

    pub(crate) async fn capture_existing_container_before_delete(
        cli: &Path,
        vm_id: &str,
        rootfs_dir: &Path,
    ) -> Result<()> {
        let _ = Self::stop_container_only(cli, vm_id).await;
        // Start attached with piped stdin kept open so PID 1 stays alive during capture even
        // when the old container uses the framed stdin loop or waits on an old projection socket.
        let mut child = Command::new(cli)
            .env_clear()
            .current_dir("/")
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .args(["start", "--attach", "--interactive", vm_id])
            .spawn()
            .with_context(|| {
                format!(
                    "start existing Apple container `{vm_id}` to capture rootfs before replacement"
                )
            })?;
        let keep_stdin_open = child.stdin.take();
        let mut running = false;
        for _ in 0..20 {
            if Self::apple_cmd(cli)
                .args(["exec", vm_id, "/bin/sh", "-c", "true"])
                .output()
                .await
                .is_ok_and(|o| o.status.success())
            {
                running = true;
                break;
            }
            if child.try_wait().ok().flatten().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let capture_res = if running {
            Self::capture_rootfs_overlay_to(cli, vm_id, rootfs_dir).await
        } else {
            Err(anyhow::anyhow!(
                "existing Apple container `{vm_id}` failed to become reachable for rootfs capture before replacement; retaining original container"
            ))
        };
        Self::force_stop_container(cli, vm_id).await;
        drop(keep_stdin_open);
        let _ = child.kill().await;
        let _ = child.wait().await;
        capture_res.with_context(|| {
            format!(
                "capture existing Apple container `{vm_id}` rootfs before replacement; aborting replacement to prevent rootfs data loss"
            )
        })
    }

    pub(crate) async fn stop_session_with_cli(
        cli: &Path,
        vm_id: &str,
        workstation_root: &Path,
        rootfs_dir: &Path,
    ) -> Result<()> {
        invalidate_apple_rootfs_capture_freshness(workstation_root);
        let capture_res = Self::capture_rootfs_overlay_to(cli, vm_id, rootfs_dir).await;
        if capture_res.is_ok() {
            let _ = mark_apple_rootfs_captured(workstation_root);
        }
        let stop_res = Self::stop_container_only(cli, vm_id).await;
        stop_res?;
        capture_res.with_context(|| {
            format!(
                "capture Apple container `{vm_id}` rootfs during shutdown; offline snapshots will fail closed until a clean capture succeeds"
            )
        })
    }

    async fn ensure_healthy_channel(
        session: &mut LiveAppleSession,
        channel_pid: &AtomicU32,
        vm_id: &str,
    ) -> Result<()> {
        let needs_restart = match &session.channel {
            Some(ch) => ch.needs_restart(),
            None => true,
        };
        if needs_restart {
            channel_pid.store(0, Ordering::Release);
            if let Some(mut ch) = session.channel.take() {
                ch.kill_and_wait(false).await;
            }
            Self::force_stop_container(&session.cli, vm_id).await;
            let _ = std::fs::remove_file(session.spec.rootfs_dir.join(APPLE_RESTORE_PENDING_FILE));
            let ch = Self::spawn_attached_channel(&session.cli, vm_id)
                .await
                .context("recover Apple container persistent VM session after timeout/cancel")?;
            channel_pid.store(ch.pid(), Ordering::Release);
            session.channel = Some(ch);
        }
        Ok(())
    }

    fn get_session_entry(
        &self,
        vm_id: &str,
    ) -> Result<(Arc<AtomicU32>, Arc<tokio::sync::Mutex<LiveAppleSession>>)> {
        let guard = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = guard
            .get(vm_id)
            .with_context(|| format!("Apple container VM `{vm_id}` is not running"))?;
        Ok((Arc::clone(&entry.channel_pid), Arc::clone(&entry.session)))
    }

    fn insert_session_entry(&self, vm_id: String, session: LiveAppleSession) {
        let pid = session.channel.as_ref().map_or(0, FramedGuestChannel::pid);
        let cli = session.cli.clone();
        let workstation_root = session.spec.workstation_root.clone();
        let rootfs_dir = session.spec.rootfs_dir.clone();
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                vm_id,
                LiveAppleEntry {
                    cli,
                    workstation_root,
                    rootfs_dir,
                    channel_pid: Arc::new(AtomicU32::new(pid)),
                    session: Arc::new(tokio::sync::Mutex::new(session)),
                },
            );
    }

    #[cfg(test)]
    pub(crate) fn insert_session_for_test(
        &self,
        cli: PathBuf,
        spec: VmLaunchSpec,
        channel: FramedGuestChannel,
    ) -> Arc<tokio::sync::Mutex<LiveAppleSession>> {
        let vm_id = spec.vm_id.clone();
        self.insert_session_entry(
            vm_id.clone(),
            LiveAppleSession {
                cli,
                spec,
                channel: Some(channel),
            },
        );
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&vm_id)
            .map(|e| Arc::clone(&e.session))
            .expect("inserted test session")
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

        let image = self.selected_image();
        let container_exists = Self::apple_cmd(&cli)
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

        let helper_dir = if spec.projection_ap_socket.is_some() {
            let helper_bytes = crate::cow_workspaces::embedded_guest_mount_helper();
            ensure!(
                !helper_bytes.is_empty(),
                "Local VM Workstation host projection on Apple container requires a Host built with ALAN_GUEST_MOUNT"
            );
            let helper_dir = spec.runtime_dir.join("guest-bin");
            std::fs::create_dir_all(&helper_dir)?;
            std::fs::set_permissions(&helper_dir, std::fs::Permissions::from_mode(0o700))?;
            write_executable_atomic(&helper_dir.join("mount"), helper_bytes)?;
            Some(helper_dir)
        } else {
            None
        };

        // Always clear any stale restore marker before starting an existing container or
        // capturing its overlay so live rootfs state is never overwritten unintentionally.
        let restore_marker = spec.rootfs_dir.join(APPLE_RESTORE_PENDING_FILE);
        let _ = std::fs::remove_file(&restore_marker);

        if plan == AppleStartPlan::ReuseExisting {
            let _ = Self::stop_container_only(&cli, &spec.vm_id).await;
            let channel = Self::spawn_attached_channel(&cli, &spec.vm_id).await?;
            invalidate_apple_rootfs_capture_freshness(&spec.workstation_root);
            self.insert_session_entry(
                spec.vm_id.clone(),
                LiveAppleSession {
                    cli,
                    spec: spec.clone(),
                    channel: Some(channel),
                },
            );
            return Ok(handle);
        }

        if let AppleStartPlan::RecreateAndRestoreOverlay {
            capture_existing_before_delete: true,
        } = plan
        {
            // Fail closed BEFORE deleting the original container if rootfs capture fails
            // (e.g. Host ENOSPC or unreachable container) so live guest packages are never lost.
            Self::capture_existing_container_before_delete(&cli, &spec.vm_id, &spec.rootfs_dir)
                .await?;
        }

        if container_exists {
            let _ = Self::apple_cmd(&cli)
                .args(["delete", "--force", &spec.vm_id])
                .output()
                .await;
        }

        let create_args = build_apple_create_args(spec, image, helper_dir.as_deref())?;
        let created = Self::apple_cmd(&cli)
            .args(&create_args)
            .output()
            .await
            .context("create Apple container Workstation VM")?;
        ensure!(
            created.status.success(),
            "Apple container VM creation failed: {}",
            String::from_utf8_lossy(&created.stderr).trim()
        );

        let restoring_overlay = matches!(plan, AppleStartPlan::RecreateAndRestoreOverlay { .. })
            && spec.rootfs_dir.join(APPLE_ROOTFS_OVERLAY_ARCHIVE).is_file();
        if restoring_overlay {
            std::fs::write(&restore_marker, b"restore\n").with_context(|| {
                format!(
                    "stage Apple rootfs overlay restore marker {}",
                    restore_marker.display()
                )
            })?;
        }

        let channel = match Self::spawn_attached_channel(&cli, &spec.vm_id).await {
            Ok(channel) => {
                let _ = std::fs::remove_file(&restore_marker);
                channel
            }
            Err(err) => {
                let _ = std::fs::remove_file(&restore_marker);
                Self::force_stop_container(&cli, &spec.vm_id).await;
                let _ = self.delete(&spec.vm_id).await;
                return Err(err);
            }
        };

        record_apple_instance_meta(
            &spec.workstation_root,
            &spec.rootfs_dir,
            Uuid::new_v4(),
            &fingerprint,
        )?;
        invalidate_apple_rootfs_capture_freshness(&spec.workstation_root);
        self.insert_session_entry(
            spec.vm_id.clone(),
            LiveAppleSession {
                cli,
                spec: spec.clone(),
                channel: Some(channel),
            },
        );
        Ok(handle)
    }

    async fn exec(&self, handle: &VmInstanceHandle, command: &str) -> Result<VmExecOutput> {
        self.exec_with_timeout(handle, command, None).await
    }

    async fn exec_with_timeout(
        &self,
        handle: &VmInstanceHandle,
        command: &str,
        timeout: Option<Duration>,
    ) -> Result<VmExecOutput> {
        let (channel_pid, session_arc) = self.get_session_entry(&handle.vm_id)?;
        let mut session = session_arc.lock().await;
        Self::ensure_healthy_channel(&mut session, &channel_pid, &handle.vm_id).await?;
        let res = session
            .channel
            .as_mut()
            .context("Apple container framed channel unavailable")?
            .exec(&handle.vm_id, command, timeout)
            .await;
        if res.is_err() {
            // Stop the container immediately so no timed-out or runaway guest descendants survive
            // past an error, while preserving the persistent container rootfs for clean recovery.
            channel_pid.store(0, Ordering::Release);
            if let Some(mut ch) = session.channel.take() {
                ch.kill_and_wait(false).await;
            }
            Self::force_stop_container(&session.cli, &handle.vm_id).await;
        }
        res
    }

    async fn suspend_for_snapshot(&self, handle: &VmInstanceHandle) -> Result<()> {
        let (channel_pid, session_arc) = self.get_session_entry(&handle.vm_id)?;
        let mut session = session_arc.lock().await;
        Self::ensure_healthy_channel(&mut session, &channel_pid, &handle.vm_id).await?;
        // Flush guest filesystem buffers before archiving writable rootfs state so zero in-flight
        // writes race with `tar`, then stop the microVM before APFS `clonefile(2)`.
        if let Some(ch) = session.channel.as_mut() {
            let _ = ch
                .exec(&handle.vm_id, "sync", Some(Duration::from_secs(10)))
                .await;
        }
        Self::capture_rootfs_overlay_to(&session.cli, &handle.vm_id, &session.spec.rootfs_dir)
            .await?;
        Self::stop_container_only(&session.cli, &handle.vm_id).await?;
        channel_pid.store(0, Ordering::Release);
        if let Some(mut ch) = session.channel.take() {
            ch.kill_and_wait(false).await;
        }
        Ok(())
    }

    async fn resume_after_snapshot(&self, handle: &VmInstanceHandle) -> Result<()> {
        let (channel_pid, session_arc) = self.get_session_entry(&handle.vm_id)?;
        let mut session = session_arc.lock().await;
        let _ = std::fs::remove_file(session.spec.rootfs_dir.join(APPLE_RESTORE_PENDING_FILE));
        let channel = Self::spawn_attached_channel(&session.cli, &handle.vm_id).await?;
        invalidate_apple_rootfs_capture_freshness(&session.spec.workstation_root);
        channel_pid.store(channel.pid(), Ordering::Release);
        session.channel = Some(channel);
        Ok(())
    }

    async fn stop(&self, handle: &VmInstanceHandle) -> Result<()> {
        let entry = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&handle.vm_id);
        match entry {
            Some(entry) => {
                // Attempt a brief bounded lock to gracefully `sync` when idle, but NEVER block
                // shutdown behind a stuck 600s `exec` (`APPLE_CAPTURE_OVERLAY_SH` already runs
                // `sync` inside its own `container exec` before archiving and stopping).
                if let Ok(mut session) =
                    tokio::time::timeout(Duration::from_secs(2), entry.session.lock()).await
                {
                    if let Some(ch) = session.channel.as_mut()
                        && !ch.needs_restart()
                    {
                        let _ = ch
                            .exec(&handle.vm_id, "sync", Some(Duration::from_secs(10)))
                            .await;
                    }
                    let res = Self::stop_session_with_cli(
                        &entry.cli,
                        &handle.vm_id,
                        &entry.workstation_root,
                        &entry.rootfs_dir,
                    )
                    .await;
                    entry.channel_pid.store(0, Ordering::Release);
                    if let Some(mut ch) = session.channel.take() {
                        ch.kill_and_wait(false).await;
                    }
                    return res;
                }

                // Busy path: capture & stop the container immediately via the CLI metadata stored
                // on `LiveAppleEntry`, then signal the attached channel process group lock-free so
                // any hung `exec` unblocks promptly.
                let res = Self::stop_session_with_cli(
                    &entry.cli,
                    &handle.vm_id,
                    &entry.workstation_root,
                    &entry.rootfs_dir,
                )
                .await;
                super::substrate_linux::kill_process_group_pid_sync(&entry.channel_pid, None);
                res
            }
            None => {
                let cli = Self::resolve_verified_cli()?;
                Self::stop_container_only(&cli, &handle.vm_id).await
            }
        }
    }

    fn stop_sync_on_drop(&self, handle: &VmInstanceHandle) {
        if let Some(entry) = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&handle.vm_id)
        {
            super::substrate_linux::kill_process_group_pid_sync(&entry.channel_pid, None);
        }
        if let Ok(cli) = Self::resolve_verified_cli() {
            let _ = std::process::Command::new(cli)
                .env_clear()
                .current_dir("/")
                .args(["stop", &handle.vm_id])
                .output();
        }
    }

    async fn delete(&self, vm_id: &str) -> Result<()> {
        let entry = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(vm_id);
        if let Some(entry) = entry {
            super::substrate_linux::kill_process_group_pid_sync(&entry.channel_pid, None);
            let mut session = entry.session.lock().await;
            if let Some(mut ch) = session.channel.take() {
                ch.kill_and_wait(false).await;
            }
        }
        let Ok(cli) = Self::resolve_verified_cli() else {
            return Ok(());
        };
        let _ = Self::apple_cmd(&cli)
            .args(["delete", "--force", vm_id])
            .output()
            .await;
        Ok(())
    }
}
