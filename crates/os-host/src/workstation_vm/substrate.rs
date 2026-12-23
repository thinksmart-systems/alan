//! Generalized persistent VM substrate reusing ADR-0067's `apple/container` (macOS
//! Apple Silicon) and `libkrun` / Linux KVM virtualization backends.
//!
//! Fails closed when no qualified hypervisor backend is available — never silently
//! downgrades a Local VM Workstation to unsandboxed Host-native execution.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

#[cfg(target_os = "macos")]
const APPLE_CONTAINER_CODESIGN_REQ: &str = r#"-R=anchor apple generic and identifier "com.apple.container.cli" and certificate leaf[subject.OU] = "UPBK2H6LZM""#;
#[cfg(target_os = "macos")]
const DEFAULT_WORKSTATION_IMAGE: &str = "docker.io/library/debian@sha256:40b107342c492c836922c693a23a4887e85549529400083447926c405766176d";

/// Virtualization backend kind driving a Local Persistent VM Workstation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmBackendKind {
    /// macOS Apple Silicon `apple/container` (`Virtualization.framework` + VirtioFS + vsock).
    AppleContainer,
    /// Linux KVM `libkrun` rootless microVM (`AF_VSOCK` + VirtioFS).
    LibkrunKvm,
    /// Deterministic local test substrate operating strictly inside the managed VM private disk.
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
    pub disk_image_path: PathBuf,
    pub personal_data_dir: PathBuf,
    pub projection_ap_socket: Option<PathBuf>,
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
    /// Probe whether the substrate is qualified and available on this Host.
    fn probe(&self) -> VmBackendProbe;

    /// Boot or resume the persistent VM attached to the dual-volume paths in `spec`.
    async fn start(&self, spec: &VmLaunchSpec) -> Result<VmInstanceHandle>;

    /// Execute a command inside the running VM's private persistent space.
    async fn exec(&self, handle: &VmInstanceHandle, command: &str) -> Result<VmExecOutput>;

    /// Quiesce guest buffers before taking an online snapshot of the private disk.
    async fn quiesce(&self, handle: &VmInstanceHandle) -> Result<()>;

    /// Gracefully stop the running persistent VM while keeping its private disk intact.
    async fn stop(&self, handle: &VmInstanceHandle) -> Result<()>;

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

    /// Override the guest OCI image reference used for the Workstation VM.
    pub fn with_image(mut self, image: impl Into<String>) -> Self {
        self.image_override = Some(image.into());
        self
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
}

#[async_trait]
impl VmSubstrate for AppleContainerSubstrate {
    fn probe(&self) -> VmBackendProbe {
        match Self::resolve_verified_cli() {
            Ok(cli) => VmBackendProbe {
                backend: VmBackendKind::AppleContainer,
                available: true,
                detail: format!("verified Apple container CLI at {}", cli.display()),
            },
            Err(err) => VmBackendProbe {
                backend: VmBackendKind::AppleContainer,
                available: false,
                detail: err.to_string(),
            },
        }
    }

    async fn start(&self, spec: &VmLaunchSpec) -> Result<VmInstanceHandle> {
        let cli = Self::resolve_verified_cli()?;
        let data_dir = spec
            .personal_data_dir
            .to_str()
            .context("invalid workstation personal data path")?;
        let disk_parent = spec
            .disk_image_path
            .parent()
            .and_then(Path::to_str)
            .context("invalid workstation disk image directory")?;
        ensure!(
            !data_dir.contains([':', ',']) && !disk_parent.contains([':', ',']),
            "unsupported colon or comma in workstation volume path"
        );

        let image = self.image_override.as_deref().unwrap_or({
            #[cfg(target_os = "macos")]
            {
                DEFAULT_WORKSTATION_IMAGE
            }
            #[cfg(not(target_os = "macos"))]
            {
                "unavailable"
            }
        });

        let apple = || {
            let mut cmd = Command::new(&cli);
            cmd.env_clear()
                .current_dir("/")
                .kill_on_drop(true)
                .stdin(Stdio::null());
            cmd
        };

        // Recreate container config cleanly on boot while preserving the persistent private disk volume.
        let _ = apple()
            .args(["delete", "--force", &spec.vm_id])
            .output()
            .await;

        let mut create = apple();
        create
            .args(["create", "--name", &spec.vm_id])
            .args(["--cpus", &spec.cpus.to_string()])
            .args(["--memory", &format!("{}M", spec.memory_mib)])
            .args(["--volume", &format!("{data_dir}:/personal")])
            .args(["--volume", &format!("{disk_parent}:/var/lib/alan-disk")])
            .args(["--workdir", "/personal"]);
        if !spec.network_enabled {
            create.args(["--network", "none", "--no-dns"]);
        }
        if let Some(ap_sock) = &spec.projection_ap_socket {
            create.arg("--publish-socket").arg(format!(
                "{}:/run/alan/projection.ap.sock",
                ap_sock.display()
            ));
        }
        create.args([
            "--entrypoint",
            "/bin/sh",
            image,
            "-c",
            "while true; do sleep 3600; done",
        ]);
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
        ensure!(
            started.status.success(),
            "Apple container VM start failed: {}",
            String::from_utf8_lossy(&started.stderr).trim()
        );

        Ok(VmInstanceHandle {
            backend: VmBackendKind::AppleContainer,
            vm_id: spec.vm_id.clone(),
            pid: None,
            detail: format!("apple/container persistent VM `{}`", spec.vm_id),
        })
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
        let _ = self.exec(handle, "sync").await?;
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

/// Linux KVM / `libkrun` persistent Workstation VM backend (ADR-0067 / ADR-0073).
#[derive(Clone, Debug, Default)]
pub struct LibkrunKvmSubstrate {
    children: Arc<tokio::sync::Mutex<std::collections::HashMap<String, tokio::process::Child>>>,
}

impl LibkrunKvmSubstrate {
    /// Construct a Linux KVM / `libkrun` persistent Workstation substrate.
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(target_os = "linux")]
    fn check_prerequisites() -> Result<()> {
        use std::os::unix::fs::MetadataExt;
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
                detail: "accessible /dev/kvm + unprivileged userns + libkrun.so.1".to_string(),
            },
            Err(err) => VmBackendProbe {
                backend: VmBackendKind::LibkrunKvm,
                available: false,
                detail: err.to_string(),
            },
        }
    }

    async fn start(&self, spec: &VmLaunchSpec) -> Result<VmInstanceHandle> {
        Self::check_prerequisites()?;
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
            .arg(&spec.personal_data_dir)
            .arg(spec.cpus.to_string())
            .arg(spec.memory_mib.to_string());
        if let Some(ap_sock) = &spec.projection_ap_socket {
            launch.arg(ap_sock);
        }
        let child = launch
            .current_dir("/")
            .env_clear()
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("launch rootless libkrun persistent Workstation VM")?;
        let pid = child.id().context("missing libkrun VM process pid")?;
        self.children.lock().await.insert(spec.vm_id.clone(), child);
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

    async fn exec(&self, handle: &VmInstanceHandle, _command: &str) -> Result<VmExecOutput> {
        bail!(
            "direct exec on libkrun VM `{}` requires guest vsock agent channel",
            handle.vm_id
        )
    }

    async fn quiesce(&self, _handle: &VmInstanceHandle) -> Result<()> {
        Ok(())
    }

    async fn stop(&self, handle: &VmInstanceHandle) -> Result<()> {
        if let Some(mut child) = self.children.lock().await.remove(&handle.vm_id) {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        Ok(())
    }

    async fn delete(&self, vm_id: &str) -> Result<()> {
        if let Some(mut child) = self.children.lock().await.remove(vm_id) {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        Ok(())
    }
}

const LIBKRUN_PERSISTENT_BOOTSTRAP_PY: &str = r#"
import ctypes as c, os, sys
lib = c.CDLL("libkrun.so.1")
def checked(r):
    if r < 0: raise OSError(-r, os.strerror(-r))
    return r
checked(lib.krun_set_log_level(1))
ctx = checked(lib.krun_create_ctx())
checked(lib.krun_set_vm_config(ctx, int(sys.argv[2]), int(sys.argv[3])))
checked(lib.krun_disable_implicit_vsock(ctx))
checked(lib.krun_set_root(ctx, os.fsencode(sys.argv[1])))
if len(sys.argv) >= 5:
    checked(lib.krun_add_vsock(ctx, 0))
    checked(lib.krun_add_vsock_port(ctx, 9100, os.fsencode(sys.argv[4])))
args = (c.c_char_p * 3)(b"sh", b"-c", b"while true; do sleep 3600; done")
env = (c.c_char_p * 2)(b"PATH=/bin:/usr/bin", None)
checked(lib.krun_set_exec(ctx, b"/bin/sh", args, env))
checked(lib.krun_start_enter(ctx))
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

    async fn delete(&self, _vm_id: &str) -> Result<()> {
        Ok(())
    }
}

/// Deterministic, hermetic VM substrate for cross-platform automated verification on CI runners
/// without nested KVM or `apple/container`.
///
/// Operates strictly on the Workstation's managed private disk image and personal directory
/// (zero ambient `$HOME` access) while exercising the real dual-volume lifecycle, `aP`
/// attachment endpoint, and `aP` host-projection socket boundary.
#[derive(Clone, Debug, Default)]
pub struct SimulatedVmSubstrate {
    running: Arc<Mutex<std::collections::HashMap<String, VmLaunchSpec>>>,
}

impl SimulatedVmSubstrate {
    /// Create a new deterministic in-process VM substrate harness.
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl VmSubstrate for SimulatedVmSubstrate {
    fn probe(&self) -> VmBackendProbe {
        VmBackendProbe {
            backend: VmBackendKind::Simulated,
            available: true,
            detail: "deterministic local VM workstation harness".to_string(),
        }
    }

    async fn start(&self, spec: &VmLaunchSpec) -> Result<VmInstanceHandle> {
        ensure!(
            spec.personal_data_dir.is_dir() && spec.disk_image_path.is_file(),
            "simulated VM requires provisioned private disk and personal data dir"
        );
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(spec.vm_id.clone(), spec.clone());
        Ok(VmInstanceHandle {
            backend: VmBackendKind::Simulated,
            vm_id: spec.vm_id.clone(),
            pid: Some(std::process::id()),
            detail: format!("simulated persistent VM `{}`", spec.vm_id),
        })
    }

    async fn exec(&self, handle: &VmInstanceHandle, command: &str) -> Result<VmExecOutput> {
        let spec = self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle.vm_id)
            .cloned()
            .with_context(|| format!("simulated VM `{}` is not running", handle.vm_id))?;

        let personal = spec.personal_data_dir.join("personal");
        let trimmed = command.trim();
        if let Some(rest) = trimmed.strip_prefix("write ") {
            let (rel, content) = rest
                .split_once(' ')
                .context("simulated `write <rel> <content>` requires path and content")?;
            let target = safe_relative_target(&personal, rel)?;
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&target, content.as_bytes())?;
            return Ok(VmExecOutput {
                exit_code: 0,
                stdout: format!("wrote {rel}\n"),
                stderr: String::new(),
            });
        }
        if let Some(rel) = trimmed.strip_prefix("read ") {
            let target = safe_relative_target(&personal, rel.trim())?;
            let data = std::fs::read_to_string(&target)?;
            return Ok(VmExecOutput {
                exit_code: 0,
                stdout: data,
                stderr: String::new(),
            });
        }
        if trimmed == "wipe-personal" {
            if personal.exists() {
                for entry in std::fs::read_dir(&personal)? {
                    let entry = entry?;
                    let path = entry.path();
                    if path.is_dir() {
                        std::fs::remove_dir_all(&path)?;
                    } else {
                        std::fs::remove_file(&path)?;
                    }
                }
            }
            return Ok(VmExecOutput {
                exit_code: 0,
                stdout: "wiped personal space\n".to_string(),
                stderr: String::new(),
            });
        }
        if let Some(marker) = trimmed.strip_prefix("write-disk-header ") {
            use std::io::{Seek, SeekFrom, Write};
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&spec.disk_image_path)?;
            file.seek(SeekFrom::Start(0))?;
            let mut block = [0u8; 64];
            let bytes = marker.as_bytes();
            let copy_len = bytes.len().min(block.len());
            block[..copy_len].copy_from_slice(&bytes[..copy_len]);
            file.write_all(&block)?;
            file.sync_all()?;
            return Ok(VmExecOutput {
                exit_code: 0,
                stdout: "updated disk header\n".to_string(),
                stderr: String::new(),
            });
        }
        bail!("unsupported simulated VM command `{trimmed}`")
    }

    async fn quiesce(&self, handle: &VmInstanceHandle) -> Result<()> {
        let running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(
            running.contains_key(&handle.vm_id),
            "simulated VM `{}` is not running",
            handle.vm_id
        );
        Ok(())
    }

    async fn stop(&self, handle: &VmInstanceHandle) -> Result<()> {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&handle.vm_id);
        Ok(())
    }

    async fn delete(&self, vm_id: &str) -> Result<()> {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(vm_id);
        Ok(())
    }
}

fn safe_relative_target(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    ensure!(
        !rel_path.is_absolute()
            && !rel_path.as_os_str().is_empty()
            && rel_path
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
        "simulated VM path must be a safe relative path inside /personal: `{rel}`"
    );
    Ok(root.join(rel_path))
}
