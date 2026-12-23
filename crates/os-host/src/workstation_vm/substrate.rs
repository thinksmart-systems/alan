//! Generalized persistent VM substrate reusing ADR-0067's `apple/container` (macOS
//! Apple Silicon) and `libkrun` / Linux KVM virtualization backends.
//!
//! Fails closed when no qualified hypervisor backend, daemon, or guest runtime is
//! available — never silently downgrades a Local VM Workstation to unsandboxed Host
//! execution and never reports a VM started before confirming live guest readiness.

#[cfg(target_os = "linux")]
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use super::host_projection::ProjectionBridgeMode;

#[cfg(target_os = "macos")]
const APPLE_CONTAINER_CODESIGN_REQ: &str = r#"-R=anchor apple generic and identifier "com.apple.container.cli" and certificate leaf[subject.OU] = "UPBK2H6LZM""#;
#[cfg(target_os = "macos")]
const DEFAULT_WORKSTATION_IMAGE: &str = "docker.io/library/rust@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900";
#[cfg(target_os = "linux")]
const GUEST_BOOT_TIMEOUT: Duration = Duration::from_secs(20);
#[cfg(target_os = "linux")]
const GUEST_READY_MARKER: &str = "alan-workstation-ready";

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

    /// Quiesce guest buffers before taking an online snapshot of the private disk.
    async fn quiesce(&self, handle: &VmInstanceHandle) -> Result<()>;

    /// Gracefully stop the running persistent VM while keeping its private disk intact.
    async fn stop(&self, handle: &VmInstanceHandle) -> Result<()>;

    /// Best-effort synchronous stop invoked by [`super::RunningWorkstationVm`]'s `Drop` guard
    /// if dropped without awaiting `.stop()`.
    fn stop_sync_on_drop(&self, handle: &VmInstanceHandle);

    /// Remove any hypervisor container/VM registration for `vm_id` during reset.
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

/// macOS Apple Silicon `apple/container` persistent Workstation VM backend (ADR-0067 / ADR-0073).
#[derive(Clone, Debug, Default)]
pub struct AppleContainerSubstrate {
    image_override: Option<String>,
}

impl AppleContainerSubstrate {
    /// Construct an Apple Silicon `apple/container` persistent Workstation substrate.
    pub fn new() -> Self {
        Self {
            image_override: None,
        }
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
        let image_dir = spec
            .disk_image_path
            .parent()
            .and_then(Path::to_str)
            .context("invalid workstation disk image directory")?;
        ensure!(
            [personal_dir, cache_dir, browser_dir, image_dir]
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

        let _ = apple()
            .args(["delete", "--force", &spec.vm_id])
            .output()
            .await;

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
            .args(["--volume", &format!("{image_dir}:/var/lib/alan-disk")])
            .args(["--workdir", "/personal"]);
        if !spec.network_enabled {
            create.args(["--network", "none", "--no-dns"]);
        }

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
            std::fs::write(&helper_bin, helper_bytes)?;
            std::fs::set_permissions(&helper_bin, std::fs::Permissions::from_mode(0o555))?;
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

        // Confirm live guest execution (and FUSE host projection mount when enabled) before
        // reporting the VM booted.
        let handle = VmInstanceHandle {
            backend: VmBackendKind::AppleContainer,
            vm_id: spec.vm_id.clone(),
            pid: None,
            detail: format!("apple/container persistent VM `{}`", spec.vm_id),
        };
        let readiness_cmd = match (&spec.projection_ap_socket, &spec.projection_mount_point) {
            (Some(_), Some(mount_point)) => {
                format!("test -d /personal && test -d '{mount_point}'")
            }
            _ => "test -d /personal".to_string(),
        };
        let mut ready = false;
        for _ in 0..20 {
            if matches!(self.exec(&handle, &readiness_cmd).await, Ok(ref out) if out.exit_code == 0)
            {
                ready = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        if !ready {
            let _ = self.stop(&handle).await;
            let _ = self.delete(&spec.vm_id).await;
            bail!("Apple container VM started but failed guest readiness verification");
        }
        Ok(handle)
    }

    async fn exec(&self, handle: &VmInstanceHandle, command: &str) -> Result<VmExecOutput> {
        let cli = Self::resolve_verified_cli()?;
        let output = Command::new(&cli)
            .env_clear()
            .current_dir("/")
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

    async fn quiesce(&self, handle: &VmInstanceHandle) -> Result<()> {
        let out = self.exec(handle, "sync").await?;
        ensure!(
            out.exit_code == 0,
            "Apple container guest quiesce failed (exit={})",
            out.exit_code
        );
        Ok(())
    }

    async fn stop(&self, handle: &VmInstanceHandle) -> Result<()> {
        let cli = Self::resolve_verified_cli()?;
        let output = Command::new(&cli)
            .env_clear()
            .current_dir("/")
            .args(["stop", &handle.vm_id])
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

#[cfg(target_os = "linux")]
struct LiveLibkrunSession {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    stdout: tokio::io::BufReader<tokio::process::ChildStdout>,
}

/// Linux KVM / `libkrun` persistent Workstation VM backend (ADR-0067 / ADR-0073).
#[derive(Clone, Default)]
pub struct LibkrunKvmSubstrate {
    #[cfg(target_os = "linux")]
    sessions: Arc<tokio::sync::Mutex<HashMap<String, LiveLibkrunSession>>>,
    #[cfg(not(target_os = "linux"))]
    _phantom: (),
}

impl std::fmt::Debug for LibkrunKvmSubstrate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibkrunKvmSubstrate").finish()
    }
}

impl LibkrunKvmSubstrate {
    /// Construct a Linux KVM / `libkrun` persistent Workstation substrate.
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(target_os = "linux")]
    fn check_prerequisites() -> Result<()> {
        use std::os::unix::fs::MetadataExt;

        ensure!(
            !crate::cow_workspaces::embedded_guest_busybox().is_empty()
                && !crate::cow_workspaces::embedded_guest_mount_helper().is_empty(),
            "Local VM Workstation on Linux requires a Host built with static Linux BusyBox (ALAN_GUEST_BUSYBOX) and alan-guest-mount (ALAN_GUEST_MOUNT)"
        );
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .context("Local VM Workstation on Linux requires accessible /dev/kvm")?;
        ensure!(
            std::fs::metadata("/proc/self")?.uid() != 0,
            "Local VM Workstation requires an unprivileged Host user"
        );
        ensure!(
            Path::new("/usr/bin/unshare").is_file(),
            "Local VM Workstation requires /usr/bin/unshare"
        );
        ensure!(
            Path::new("/usr/bin/python3").is_file(),
            "Local VM Workstation requires /usr/bin/python3"
        );
        let has_libkrun = [
            "/usr/lib/libkrun.so.1",
            "/usr/lib64/libkrun.so.1",
            "/usr/lib/x86_64-linux-gnu/libkrun.so.1",
            "/usr/lib/aarch64-linux-gnu/libkrun.so.1",
            "/usr/local/lib/libkrun.so.1",
        ]
        .iter()
        .any(|p| Path::new(p).exists());
        ensure!(
            has_libkrun,
            "Local VM Workstation on Linux requires libkrun.so.1 installed on the host"
        );
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    fn check_prerequisites() -> Result<()> {
        bail!("LibkrunKvmSubstrate is only supported on Linux with /dev/kvm")
    }
}

#[async_trait]
impl VmSubstrate for LibkrunKvmSubstrate {
    fn probe(&self) -> VmBackendProbe {
        match Self::check_prerequisites() {
            Ok(()) => VmBackendProbe {
                backend: VmBackendKind::LibkrunKvm,
                available: true,
                detail: "accessible /dev/kvm + unprivileged userns + libkrun.so.1 + guest rootfs"
                    .to_string(),
            },
            Err(err) => VmBackendProbe {
                backend: VmBackendKind::LibkrunKvm,
                available: false,
                detail: err.to_string(),
            },
        }
    }

    fn projection_bridge_mode(&self) -> ProjectionBridgeMode {
        ProjectionBridgeMode::HostListen
    }

    #[cfg(target_os = "linux")]
    async fn start(&self, spec: &VmLaunchSpec) -> Result<VmInstanceHandle> {
        use std::os::unix::fs::PermissionsExt;
        use tokio::io::AsyncBufReadExt;

        Self::check_prerequisites()?;

        let rootfs = spec.runtime_dir.join("kvm-rootfs");
        if rootfs.exists() {
            let _ = std::fs::remove_dir_all(&rootfs);
        }
        std::fs::create_dir_all(&rootfs)?;
        for sub in [
            "bin",
            "dev",
            "proc",
            "sys",
            "tmp",
            "run",
            "etc",
            "personal",
            "var/lib/alan-cache",
            "var/lib/alan-browser-profile",
        ] {
            std::fs::create_dir_all(rootfs.join(sub))?;
        }
        let busybox = rootfs.join("bin/busybox");
        std::fs::write(&busybox, crate::cow_workspaces::embedded_guest_busybox())?;
        std::fs::set_permissions(&busybox, std::fs::Permissions::from_mode(0o555))?;
        let mount_bin = rootfs.join("mount");
        std::fs::write(
            &mount_bin,
            crate::cow_workspaces::embedded_guest_mount_helper(),
        )?;
        std::fs::set_permissions(&mount_bin, std::fs::Permissions::from_mode(0o555))?;
        std::fs::write(rootfs.join("boot.sh"), LIBKRUN_GUEST_BOOT_SH)?;
        std::fs::write(rootfs.join("start"), LIBKRUN_GUEST_AGENT_LOOP_SH)?;

        let mut launch = Command::new("/usr/bin/unshare");
        launch.args(["--user", "--map-root-user", "--mount"]);
        if !spec.network_enabled {
            launch.arg("--net");
        }
        launch
            .args([
                "/usr/bin/python3",
                "-IS",
                "-c",
                LIBKRUN_PERSISTENT_BOOTSTRAP_PY,
            ])
            .arg(&rootfs)
            .arg(&spec.personal_dir)
            .arg(&spec.cache_dir)
            .arg(&spec.browser_profile_dir)
            .arg(&spec.disk_image_path)
            .arg(spec.cpus.to_string())
            .arg(spec.memory_mib.to_string());
        if let Some(ap_sock) = &spec.projection_ap_socket {
            launch.arg(ap_sock);
        }

        let mut child = launch
            .current_dir("/")
            .env_clear()
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("launch rootless libkrun persistent Workstation VM")?;
        let pid = child.id().context("missing libkrun VM process pid")?;
        let stdin = child.stdin.take().context("missing libkrun stdin")?;
        let stdout = child.stdout.take().context("missing libkrun stdout")?;
        let mut reader = tokio::io::BufReader::new(stdout);

        // Confirm live guest execution before reporting `linux-kvm` running (container-execution-arena).
        let mut ready_line = String::new();
        let ready =
            tokio::time::timeout(GUEST_BOOT_TIMEOUT, reader.read_line(&mut ready_line)).await;
        match ready {
            Ok(Ok(n)) if n > 0 && ready_line.trim() == GUEST_READY_MARKER => {}
            _ => {
                let _ = child.kill().await;
                let out = child.wait_with_output().await.ok();
                let stderr = out
                    .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
                    .unwrap_or_default();
                bail!(
                    "libkrun KVM guest failed readiness handshake (got {:?}, stderr: {})",
                    ready_line.trim(),
                    stderr
                );
            }
        }

        self.sessions.lock().await.insert(
            spec.vm_id.clone(),
            LiveLibkrunSession {
                child,
                stdin,
                stdout: reader,
            },
        );
        Ok(VmInstanceHandle {
            backend: VmBackendKind::LibkrunKvm,
            vm_id: spec.vm_id.clone(),
            pid: Some(pid),
            detail: format!(
                "linux-kvm libkrun persistent VM `{}` (pid={pid})",
                spec.vm_id
            ),
        })
    }

    #[cfg(not(target_os = "linux"))]
    async fn start(&self, _spec: &VmLaunchSpec) -> Result<VmInstanceHandle> {
        Self::check_prerequisites()?;
        unreachable!()
    }

    #[cfg(target_os = "linux")]
    async fn exec(&self, handle: &VmInstanceHandle, command: &str) -> Result<VmExecOutput> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        ensure!(
            !command.contains('\n') && !command.contains('\r'),
            "libkrun guest exec command must be single-line"
        );
        let mut sessions = self.sessions.lock().await;
        let session = sessions
            .get_mut(&handle.vm_id)
            .with_context(|| format!("libkrun VM `{}` is not running", handle.vm_id))?;

        let sentinel = format!("__ALAN_DONE_{}__", uuid::Uuid::new_v4().simple());
        let line = format!("{sentinel}\t{command}\n");
        session.stdin.write_all(line.as_bytes()).await?;
        session.stdin.flush().await?;

        let mut stdout = String::new();
        let mut buf = String::new();
        loop {
            buf.clear();
            let n = session.stdout.read_line(&mut buf).await?;
            ensure!(n > 0, "libkrun guest closed stdout unexpectedly");
            if let Some(code_str) = buf.trim_end().strip_prefix(&format!("{sentinel}:")) {
                let exit_code = code_str.trim().parse::<i32>().unwrap_or(-1);
                return Ok(VmExecOutput {
                    exit_code,
                    stdout,
                    stderr: String::new(),
                });
            }
            stdout.push_str(&buf);
        }
    }

    #[cfg(not(target_os = "linux"))]
    async fn exec(&self, _handle: &VmInstanceHandle, _command: &str) -> Result<VmExecOutput> {
        Self::check_prerequisites()?;
        unreachable!()
    }

    async fn quiesce(&self, handle: &VmInstanceHandle) -> Result<()> {
        let out = self.exec(handle, "sync").await?;
        ensure!(
            out.exit_code == 0,
            "libkrun guest quiesce failed (exit={})",
            out.exit_code
        );
        Ok(())
    }

    async fn stop(&self, handle: &VmInstanceHandle) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(mut session) = self.sessions.lock().await.remove(&handle.vm_id) {
            let _ = session.child.kill().await;
            let _ = session.child.wait().await;
        }
        let _ = handle;
        Ok(())
    }

    fn stop_sync_on_drop(&self, handle: &VmInstanceHandle) {
        #[cfg(target_os = "linux")]
        if let Ok(mut guard) = self.sessions.try_lock()
            && let Some(mut session) = guard.remove(&handle.vm_id)
        {
            let _ = session.child.start_kill();
        }
        let _ = handle;
    }

    async fn delete(&self, vm_id: &str) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(mut session) = self.sessions.lock().await.remove(vm_id) {
            let _ = session.child.kill().await;
            let _ = session.child.wait().await;
        }
        let _ = vm_id;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
const LIBKRUN_GUEST_BOOT_SH: &str = r#"set -e
/bin/busybox --install -s /bin
mount -t virtiofs personal /personal
mount -t virtiofs alan_cache /var/lib/alan-cache
mount -t virtiofs alan_browser /var/lib/alan-browser-profile
exec /mount "$1"
"#;

#[cfg(target_os = "linux")]
const LIBKRUN_GUEST_AGENT_LOOP_SH: &str = r#"cd /personal || exit 1
printf 'alan-workstation-ready\n'
while IFS="$(printf '\t')" read -r sentinel cmd; do
    [ -z "$sentinel" ] && continue
    rc=0
    /bin/sh -c "$cmd" 2>&1 || rc=$?
    printf '%s:%d\n' "$sentinel" "$rc"
done
"#;

#[cfg(target_os = "linux")]
const LIBKRUN_PERSISTENT_BOOTSTRAP_PY: &str = r#"
import ctypes as c, os, sys
lib = c.CDLL("libkrun.so.1")
def checked(r):
    if r < 0: raise OSError(-r, os.strerror(-r))
    return r
checked(lib.krun_set_log_level(1))
ctx = checked(lib.krun_create_ctx())
checked(lib.krun_set_vm_config(ctx, int(sys.argv[6]), int(sys.argv[7])))
checked(lib.krun_disable_implicit_vsock(ctx))
checked(lib.krun_set_root(ctx, os.fsencode(sys.argv[1])))
checked(lib.krun_add_virtiofs(ctx, b"personal", os.fsencode(sys.argv[2])))
checked(lib.krun_add_virtiofs(ctx, b"alan_cache", os.fsencode(sys.argv[3])))
checked(lib.krun_add_virtiofs(ctx, b"alan_browser", os.fsencode(sys.argv[4])))
checked(lib.krun_add_disk(ctx, b"alandisk", os.fsencode(sys.argv[5]), False))
mode = b"--offline"
if len(sys.argv) >= 9:
    checked(lib.krun_add_vsock(ctx, 0))
    checked(lib.krun_add_vsock_port(ctx, 9100, os.fsencode(sys.argv[8])))
    mode = b"--vsock"
args = (c.c_char_p * 4)(b"sh", b"/boot.sh", mode, None)
env = (c.c_char_p * 2)(b"PATH=/bin", None)
checked(lib.krun_set_exec(ctx, b"/bin/busybox", args, env))
checked(lib.krun_start_enter(ctx))
sys.exit(125)
"#;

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

    async fn quiesce(&self, _handle: &VmInstanceHandle) -> Result<()> {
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
