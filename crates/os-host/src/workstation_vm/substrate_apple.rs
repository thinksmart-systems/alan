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
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use uuid::Uuid;

use super::host_projection::ProjectionBridgeMode;
use super::substrate::{
    VmBackendKind, VmBackendProbe, VmExecOutput, VmInstanceHandle, VmLaunchSpec, VmSubstrate,
};
use super::substrate_linux::{
    FramedGuestChannel, LIBKRUN_GUEST_AGENT_LOOP_SH, write_executable_atomic,
};

#[cfg(target_os = "macos")]
const APPLE_CONTAINER_CODESIGN_REQ: &str = r#"-R=anchor apple generic and identifier "com.apple.container.cli" and certificate leaf[subject.OU] = "UPBK2H6LZM""#;
#[cfg(target_os = "macos")]
const DEFAULT_WORKSTATION_IMAGE: &str = "docker.io/library/rust@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900";

const APPLE_INSTANCE_META_FILE: &str = ".alan-apple-instance.json";
const APPLE_ACTIVE_GEN_FILE: &str = ".alan-apple-gen";
const APPLE_CAPTURE_FRESH_FILE: &str = ".alan-apple-rootfs-captured";
pub(crate) const APPLE_ROOTFS_OVERLAY_ARCHIVE: &str = "rootfs-overlay.tar";
pub(crate) const APPLE_RESTORE_PENDING_FILE: &str = ".restore-pending";
/// Bump whenever container entrypoint or init-phase protocol changes so existing containers
/// capture their overlay and recreate cleanly under the new protocol.
const APPLE_INIT_PROTOCOL_VERSION: u32 = 2;

/// Minimal capabilities granted strictly for PID 1 controlled initialization (restoring
/// non-root ownership/permissions from `rootfs-overlay.tar`, Host-controlled read-only archive
/// capture of `_apt`-owned directories, and dropping the bounding set via `CAP_SETPCAP`).
/// All capabilities are permanently dropped + `NoNewPrivs=1` before any user/agent workload runs.
const APPLE_CONTROLLED_INIT_CAPS: &[&str] = &[
    "CAP_CHOWN",
    "CAP_FOWNER",
    "CAP_DAC_OVERRIDE",
    "CAP_DAC_READ_SEARCH",
    "CAP_SETPCAP",
];

/// Host-controlled complete persistent rootfs capture script streamed to Host stdout into a
/// staged archive.
///
/// Captures the entire root filesystem (`--one-file-system -cpf - .`) so installed packages keep
/// both their `/var/lib/dpkg` metadata AND their `/usr/bin`, `/usr/lib`, `/bin`, `/etc`, `/opt`,
/// and `/usr/local` payloads across snapshot rollback and container reconfiguration, while
/// excluding runtime virtual filesystems (`/proc`, `/sys`, `/dev`, `/run`, `/tmp`), runtime
/// `/etc` bind-mounts, `/opt/alan`, and separately managed Alan/projection mounts. Uses
/// `--numeric-owner` and narrows to `CAP_DAC_READ_SEARCH` + `NoNewPrivs` via `setpriv` when
/// available.
pub(crate) const APPLE_CAPTURE_OVERLAY_SH: &str = r#"set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
sync
set -- -C / --one-file-system --numeric-owner \
    --exclude=./proc \
    --exclude=./sys \
    --exclude=./dev \
    --exclude=./run \
    --exclude=./tmp \
    --exclude=./mnt \
    --exclude=./agent \
    --exclude=./personal \
    --exclude=./opt/alan \
    --exclude=./var/lib/alan-cache \
    --exclude=./var/lib/alan-browser-profile \
    --exclude=./var/lib/alan-rootfs \
    --exclude=./var/lib/alan-disk \
    --exclude=./etc/resolv.conf \
    --exclude=./etc/hosts \
    --exclude=./etc/hostname \
    --exclude=./etc/mtab \
    -cpf - .
if command -v setpriv >/dev/null 2>&1; then
    exec setpriv --bounding-set=-all,+dac_read_search --inh-caps=-all --ambient-caps=-all --no-new-privs -- tar "$@"
fi
exec tar "$@"
"#;

/// Controlled PID 1 initialization phase run before dropping capabilities (without Host projection).
///
/// Restores `/var/lib/alan-rootfs/rootfs-overlay.tar` via default extraction (`tar --numeric-owner
/// -xpf`, which preserves existing non-empty directories while unlinking and recreating existing
/// regular files on `EEXIST` without in-place `O_TRUNC` / `ETXTBSY`) while holding init
/// capabilities when Host staged `.restore-pending`, then permanently drops all capabilities via
/// `setpriv --bounding-set=-all ... --no-new-privs` before executing `$1`.
pub(crate) const APPLE_CONTROLLED_INIT_NO_PROJ_SH: &str = r#"set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
if [ -f /var/lib/alan-rootfs/.restore-pending ]; then
    if [ -f /var/lib/alan-rootfs/rootfs-overlay.tar ]; then
        tar --numeric-owner -xpf /var/lib/alan-rootfs/rootfs-overlay.tar -C /
        sync
    fi
fi
exec setpriv --bounding-set=-all --inh-caps=-all --ambient-caps=-all --no-new-privs -- /bin/sh -c "$1"
"#;

/// Controlled PID 1 initialization phase run before dropping capabilities (with Host projection).
///
/// Restores `/var/lib/alan-rootfs/rootfs-overlay.tar` via `tar --numeric-owner -xpf` when Host
/// staged `.restore-pending`, then execs `/opt/alan/mount "$1"` (`alan-guest-mount`), which
/// mounts Guest FUSE `/mnt` + `/agent/self` and immediately drops all capabilities + sets
/// `NoNewPrivs=1` before running `$1`.
pub(crate) const APPLE_CONTROLLED_INIT_WITH_PROJ_SH: &str = r#"set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
if [ -f /var/lib/alan-rootfs/.restore-pending ]; then
    if [ -f /var/lib/alan-rootfs/rootfs-overlay.tar ]; then
        tar --numeric-owner -xpf /var/lib/alan-rootfs/rootfs-overlay.tar -C /
        sync
    fi
fi
exec /opt/alan/mount "$1"
"#;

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

/// Build the post-capability-drop inner workload script executed after controlled initialization.
///
/// Fails closed if `CapEff`, `CapPrm`, or `CapBnd` is non-zero or `NoNewPrivs` is not `1` before
/// emitting `alan-workstation-ready` and entering the shared byte-length framed execution loop.
pub(crate) fn build_apple_capability_free_loop_script(
    projection_mount_point: Option<&str>,
) -> Result<String> {
    let mut script = String::from(
        "set -u\n\
         status_file=\"${ALAN_PROC_STATUS_FILE:-/proc/self/status}\"\n\
         grep -q '^CapEff:[[:space:]]*0*$' \"$status_file\" || { echo 'workstation capability drop failed: CapEff non-zero' >&2; exit 111; }\n\
         grep -q '^CapPrm:[[:space:]]*0*$' \"$status_file\" || { echo 'workstation capability drop failed: CapPrm non-zero' >&2; exit 111; }\n\
         grep -q '^CapBnd:[[:space:]]*0*$' \"$status_file\" || { echo 'workstation capability drop failed: CapBnd non-zero' >&2; exit 111; }\n\
         grep -q '^NoNewPrivs:[[:space:]]*1$' \"$status_file\" || { echo 'workstation capability drop failed: NoNewPrivs unset' >&2; exit 111; }\n\
         test -d \"${ALAN_GUEST_WORKDIR:-/personal}\" || { echo 'missing /personal volume' >&2; exit 112; }\n",
    );
    if let Some(mount_point) = projection_mount_point {
        ensure!(
            mount_point.starts_with('/')
                && !mount_point.contains(['\'', '"', '$', '`', '\n', '\r', '\0']),
            "invalid Apple container projection mount point `{mount_point}`"
        );
        script.push_str(&format!(
            "test -d '{mount_point}' || {{ echo 'missing projection mount' >&2; exit 113; }}\n"
        ));
    }
    script.push_str(LIBKRUN_GUEST_AGENT_LOOP_SH);
    Ok(script)
}

/// Construct deterministic `apple/container create ...` arguments enforcing controlled-init
/// rootfs restoration before dropping all capabilities and mounting `/var/lib/alan-rootfs`
/// read-only so guest workloads cannot tamper with snapshot metadata or overlay archives.
pub(crate) fn build_apple_create_args(
    spec: &VmLaunchSpec,
    image: &str,
    helper_dir: Option<&Path>,
) -> Result<Vec<String>> {
    fn path_str<'a>(p: &'a Path, label: &str) -> Result<&'a str> {
        let s = p
            .to_str()
            .with_context(|| format!("invalid workstation {label} path"))?;
        ensure!(
            !s.contains([':', ',']),
            "unsupported colon or comma in workstation {label} path"
        );
        Ok(s)
    }
    let personal_dir = path_str(&spec.personal_dir, "personal directory")?;
    let cache_dir = path_str(&spec.cache_dir, "cache directory")?;
    let browser_dir = path_str(&spec.browser_profile_dir, "browser profile directory")?;
    let rootfs_dir = path_str(&spec.rootfs_dir, "rootfs directory")?;
    let image_parent = spec
        .disk_image_path
        .parent()
        .context("invalid workstation disk image directory")?;
    let image_dir = path_str(image_parent, "disk image directory")?;

    let mut args: Vec<String> = [
        "create",
        "--name",
        spec.vm_id.as_str(),
        "--interactive",
        "--cpus",
        &spec.cpus.to_string(),
        "--memory",
        &format!("{}M", spec.memory_mib),
        "--cap-drop",
        "ALL",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    for cap in APPLE_CONTROLLED_INIT_CAPS {
        args.extend(["--cap-add".into(), (*cap).into()]);
    }
    args.extend([
        "--volume".into(),
        format!("{personal_dir}:/personal"),
        "--volume".into(),
        format!("{cache_dir}:/var/lib/alan-cache"),
        "--volume".into(),
        format!("{browser_dir}:/var/lib/alan-browser-profile"),
        "--mount".into(),
        format!("type=bind,source={rootfs_dir},target=/var/lib/alan-rootfs,readonly"),
        "--volume".into(),
        format!("{image_dir}:/var/lib/alan-disk"),
        "--workdir".into(),
        "/personal".into(),
    ]);
    if !spec.network_enabled {
        args.extend(["--network".into(), "none".into(), "--no-dns".into()]);
    }

    let proj_mount = spec
        .projection_ap_socket
        .as_ref()
        .and(spec.projection_mount_point.as_deref());
    let inner_loop = build_apple_capability_free_loop_script(proj_mount)?;

    let init_script = if let Some(ap_sock) = &spec.projection_ap_socket {
        let dir = helper_dir
            .and_then(Path::to_str)
            .context("invalid Apple guest helper directory path")?;
        let sock_str = ap_sock
            .to_str()
            .context("invalid Apple projection socket path")?;
        ensure!(
            !dir.contains([':', ',']) && !sock_str.contains([':', ',']),
            "unsupported colon or comma in workstation projection path"
        );
        args.extend([
            "--cap-add".into(),
            "CAP_SYS_ADMIN".into(),
            "--mount".into(),
            format!("type=bind,source={dir},target=/opt/alan,readonly"),
            "--publish-socket".into(),
            format!("{sock_str}:/run/alan/ap.sock"),
        ]);
        APPLE_CONTROLLED_INIT_WITH_PROJ_SH
    } else {
        APPLE_CONTROLLED_INIT_NO_PROJ_SH
    };
    args.extend([
        "--entrypoint".into(),
        "/bin/sh".into(),
        image.into(),
        "-c".into(),
        init_script.into(),
        "alan-init".into(),
        inner_loop,
    ]);

    Ok(args)
}

struct LiveAppleSession {
    cli: PathBuf,
    spec: VmLaunchSpec,
    channel: Option<FramedGuestChannel>,
}

/// macOS Apple Silicon `apple/container` persistent Workstation VM backend (ADR-0067 / ADR-0073).
#[derive(Clone, Default)]
pub struct AppleContainerSubstrate {
    image_override: Option<String>,
    sessions: Arc<tokio::sync::Mutex<HashMap<String, LiveAppleSession>>>,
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
            Ok(child) => child.wait_with_output().await,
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

    async fn ensure_healthy_channel(session: &mut LiveAppleSession, vm_id: &str) -> Result<()> {
        let needs_restart = match &session.channel {
            Some(ch) => ch.needs_restart(),
            None => true,
        };
        if needs_restart {
            if let Some(mut ch) = session.channel.take() {
                ch.kill_and_wait(false).await;
            }
            Self::force_stop_container(&session.cli, vm_id).await;
            let _ = std::fs::remove_file(session.spec.rootfs_dir.join(APPLE_RESTORE_PENDING_FILE));
            let ch = Self::spawn_attached_channel(&session.cli, vm_id)
                .await
                .context("recover Apple container persistent VM session after timeout/cancel")?;
            session.channel = Some(ch);
        }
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
            self.sessions.lock().await.insert(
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
        self.sessions.lock().await.insert(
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
        let mut sessions = self.sessions.lock().await;
        let session = sessions
            .get_mut(&handle.vm_id)
            .with_context(|| format!("Apple container VM `{}` is not running", handle.vm_id))?;
        Self::ensure_healthy_channel(session, &handle.vm_id).await?;
        let res = session
            .channel
            .as_mut()
            .context("Apple container framed channel unavailable")?
            .exec(&handle.vm_id, command, timeout)
            .await;
        if res.is_err() {
            // Stop the container immediately so no timed-out or runaway guest descendants survive
            // past an error, while preserving the persistent container rootfs for clean recovery.
            if let Some(mut ch) = session.channel.take() {
                ch.kill_and_wait(false).await;
            }
            Self::force_stop_container(&session.cli, &handle.vm_id).await;
        }
        res
    }

    async fn suspend_for_snapshot(&self, handle: &VmInstanceHandle) -> Result<()> {
        let mut sessions = self.sessions.lock().await;
        let session = sessions
            .get_mut(&handle.vm_id)
            .with_context(|| format!("Apple container VM `{}` is not running", handle.vm_id))?;
        Self::ensure_healthy_channel(session, &handle.vm_id).await?;
        // Capture writable guest rootfs state into Host-owned `disk/data/rootfs/rootfs-overlay.tar`
        // and flush buffers, then stop the microVM so zero background writers can mutate `disk/`
        // while APFS `clonefile(2)` clones the snapshot.
        Self::capture_rootfs_overlay_to(&session.cli, &handle.vm_id, &session.spec.rootfs_dir)
            .await?;
        Self::stop_container_only(&session.cli, &handle.vm_id).await?;
        if let Some(mut ch) = session.channel.take() {
            ch.kill_and_wait(false).await;
        }
        Ok(())
    }

    async fn resume_after_snapshot(&self, handle: &VmInstanceHandle) -> Result<()> {
        let mut sessions = self.sessions.lock().await;
        let session = sessions
            .get_mut(&handle.vm_id)
            .with_context(|| format!("Apple container VM `{}` is not running", handle.vm_id))?;
        let _ = std::fs::remove_file(session.spec.rootfs_dir.join(APPLE_RESTORE_PENDING_FILE));
        let channel = Self::spawn_attached_channel(&session.cli, &handle.vm_id).await?;
        invalidate_apple_rootfs_capture_freshness(&session.spec.workstation_root);
        session.channel = Some(channel);
        Ok(())
    }

    async fn stop(&self, handle: &VmInstanceHandle) -> Result<()> {
        let session = self.sessions.lock().await.remove(&handle.vm_id);
        match session {
            Some(mut session) => {
                let res = Self::stop_session_with_cli(
                    &session.cli,
                    &handle.vm_id,
                    &session.spec.workstation_root,
                    &session.spec.rootfs_dir,
                )
                .await;
                if let Some(mut ch) = session.channel.take() {
                    ch.kill_and_wait(false).await;
                }
                res
            }
            None => {
                let cli = Self::resolve_verified_cli()?;
                Self::stop_container_only(&cli, &handle.vm_id).await
            }
        }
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
        if let Some(mut session) = self.sessions.lock().await.remove(vm_id)
            && let Some(mut ch) = session.channel.take()
        {
            ch.kill_and_wait(false).await;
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
